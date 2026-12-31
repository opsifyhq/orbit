//! A report run from the work ledger (#739, ADR 0026): admitted work is started as an
//! ordinary execution, held to its work contract, followed to its end from
//! PostgreSQL, and completed only when the control plane delivered its output.

use super::output_delivery::{delivery_app, guard, make_output, start_hook};
use super::responsibilities::{act, create, history, id_of, occurrence, report, with, work};
use super::*;
use orbit_api::output_delivery::deliver_pending;
use orbit_api::work_runs::{self, tick};

/// A report whose only evidence is a delivered output: the one this build runs.
fn delivered(name: &str, agent: Uuid, connections: &[Uuid], tell: Uuid) -> Value {
    with(
        report(name, agent, connections, tell),
        "/evidence",
        json!([{ "id": "delivery", "evaluator": "output_delivered.v1" }]),
    )
}

/// An active agent of its own, so that one test's runs do not meet another's limits.
async fn agent(app: &TestApp, owner: Uuid, connectors: Value, level: u8) -> Uuid {
    let mut value = definition();
    value["metadata"]["name"] = json!(format!("Reporter {}", Uuid::now_v7()));
    value["spec"]["connectors"] = connectors;
    value["spec"]["autonomy"]["level"] = json!(level);
    let definition: orbit_domain::AgentDefinition = serde_json::from_value(value).unwrap();
    let (agent, _) = app
        .store
        .create_agent(app.org_id, Some(owner), &definition)
        .await
        .unwrap();
    app.store
        .set_agent_status(app.org_id, agent.id, orbit_domain::AgentStatus::Active)
        .await
        .unwrap();
    app.store
        .assign_resource_owner(app.org_id, "agents", agent.id, owner)
        .await
        .unwrap();
    agent.id
}

/// A hit is recorded before the HTTP response and may belong to a prior
/// delivery. Wait for this test organization's durable result too. Callers
/// distinguish successful delivery from an exhausted delivery with no answer.
async fn deliver_to(app: &TestApp, hook: &super::output_delivery::Hook) {
    for _ in 0..100 {
        deliver_pending(&app.state).await;
        let finished: bool = sqlx::query_scalar(
            "SELECT coalesce(bool_and(status NOT IN ('pending', 'sending')), false)
             FROM output_deliveries WHERE org_id = $1",
        )
        .bind(app.org_id)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
        if finished && hook.count() > 0 {
            return;
        }
    }
    panic!("the report's output never reached a terminal delivery result");
}

/// Leave nothing of this test in the shared delivery queue: a delivery this test
/// caused and did not wait for would be in the way of another test's single pass.
async fn drain(app: &TestApp) {
    for _ in 0..100 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM output_deliveries \
             WHERE org_id = $1 AND status IN ('pending', 'sending')",
        )
        .bind(app.org_id)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
        if waiting == 0 {
            return;
        }
        sqlx::query(
            "UPDATE output_deliveries SET next_attempt_at = now() \
             WHERE org_id = $1 AND status = 'pending'",
        )
        .bind(app.org_id)
        .execute(app.store.pool())
        .await
        .unwrap();
        deliver_pending(&app.state).await;
    }
    panic!("this test's deliveries never left the queue");
}

struct Duty {
    token: String,
    id: Uuid,
    agent: Uuid,
}

/// A responsibility for a delivered report, with one occurrence admitted as work.
async fn admitted(app: &TestApp, name: &str, attempts: u8) -> Duty {
    let owner = owner_user(app).await;
    let token = token_for(&app.store, app.org_id, owner.id, name).await;
    let agent = agent(app, owner.id, json!([]), 2).await;
    let spec = with(
        delivered(name, agent, &[], owner.id),
        "/budgets/attemptsPerOccurrence",
        json!(attempts),
    );
    let (status, body) = create(app, &token, spec).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["runsWork"], true, "{body}");
    let id = id_of(&body);
    assert_eq!(occurrence(app, id).await, "work_admitted");
    Duty { token, id, agent }
}

async fn only_work(app: &TestApp, duty: &Duty) -> Value {
    let items = work(app, &duty.token, duty.id).await;
    assert_eq!(items.len(), 1, "{items:?}");
    items[0].clone()
}

async fn detail(app: &TestApp, duty: &Duty) -> Value {
    let item = only_work(app, duty).await;
    let (status, body) = send(
        &app.router,
        auth_get(
            &format!(
                "/api/v1/responsibilities/{}/work/{}",
                duty.id,
                item["id"].as_str().unwrap()
            ),
            &duty.token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The executions started for one agent, oldest first.
async fn runs_of(app: &TestApp, agent: Uuid) -> Vec<(Uuid, String, Option<String>)> {
    sqlx::query_as(
        "SELECT id, status, idempotency_key FROM executions WHERE agent_id = $1 ORDER BY created_at, id",
    )
    .bind(agent)
    .fetch_all(app.store.pool())
    .await
    .unwrap()
}

async fn worker(app: &TestApp, name: &str) -> (String, String) {
    let token = worker_token(&app.store, app.org_id, name).await;
    (token, format!("{name}-{}", Uuid::now_v7()))
}

/// Claim the agent's queued run as a worker and report its end.
async fn run_to(app: &TestApp, agent: Uuid, status: &str) -> Uuid {
    let (token, worker_id) = worker(app, "reports").await;
    let execution = loop {
        let claimed = claim_as(app, &token, &worker_id)
            .await
            .expect("a queued run");
        let owner: Uuid = sqlx::query_scalar("SELECT agent_id FROM executions WHERE id = $1")
            .bind(claimed)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
        if owner == agent {
            break claimed;
        }
        // Another agent's run in this organization: end it and look again.
        end_execution(app.store.pool(), claimed, "failed").await;
    };
    let base = format!("/api/v1/worker/executions/{execution}");
    let (status_code, body) = send(
        &app.router,
        worker_request("POST", &format!("{base}/running"), &token, Some(json!({}))),
    )
    .await;
    assert!(status_code.is_success(), "{status_code}: {body}");
    let (status_code, body) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("{base}/complete"),
            &token,
            Some(json!({
                "status": status,
                "output": { "text": "# Failed runs\nNone in the last 24 hours." },
                "error": (status != "succeeded").then(|| json!({ "message": "the model gave up" })),
            })),
        ),
    )
    .await;
    assert_eq!(status_code, StatusCode::OK, "{body}");
    execution
}

fn states(detail: &Value) -> Vec<String> {
    detail["transitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|transition| transition["toState"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_report_runs_once_and_completes_only_when_its_output_was_delivered() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Daily failures", 2).await;

    // The occurrence started work instead of being skipped, and the work waits.
    let occurrences = history(&app, &duty.token, duty.id).await;
    let started = occurrences
        .iter()
        .find(|occurrence| occurrence["outcome"] == "started")
        .unwrap_or_else(|| panic!("{occurrences:?}"));
    assert_eq!(started["reason"], "work_admitted");
    let item = only_work(&app, &duty).await;
    assert_eq!(item["state"], "queued", "{item}");
    assert_eq!(item["maxAttempts"], 2);
    assert!(runs_of(&app, duty.agent).await.is_empty());

    // The dispatcher claims it and creates one ordinary execution. It runs nothing.
    tick(&app.state).await.unwrap();
    let item = only_work(&app, &duty).await;
    assert_eq!(item["state"], "active", "{item}");
    let runs = runs_of(&app, duty.agent).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].1, "queued");
    assert_eq!(
        runs[0].2.as_deref(),
        Some(format!("work:{}:1", item["id"].as_str().unwrap()).as_str())
    );
    let input: Value = sqlx::query_scalar("SELECT input FROM executions WHERE id = $1")
        .bind(runs[0].0)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert!(
        input["task"]
            .as_str()
            .unwrap()
            .starts_with("Write the report \"Daily failures\" about the last 24 hours."),
        "{input}"
    );
    assert_eq!(input["workContract"]["goal"]["kind"], "report");
    assert_eq!(input["provenance"]["source"], "responsibility");
    assert_eq!(input["provenance"]["trusted"], false);
    let attempts = detail(&app, &duty).await["attempts"].clone();
    assert_eq!(attempts[0]["executionId"], json!(runs[0].0), "{attempts}");

    // More ticks while it is queued or running start nothing else.
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);

    // A worker runs it. The run's success alone completes nothing: the evidence is
    // the delivery, and it has not been made.
    let execution = run_to(&app, duty.agent, "succeeded").await;
    assert_eq!(execution, runs[0].0);
    tick(&app.state).await.unwrap();
    let item = only_work(&app, &duty).await;
    assert_eq!(item["state"], "active", "{item}");
    assert_eq!(hook.count(), 0);

    // The control plane delivers the output and the receiver answers.
    deliver_to(&app, &hook).await;
    assert_eq!(hook.count(), 1);
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "completed");
    assert_eq!(body["work"]["attempts"], 1);
    assert_eq!(states(&body), ["queued", "active", "settled"]);
    assert_eq!(body["attempts"][0]["result"], "succeeded", "{body}");

    // Settled work is not run again, and the delivery is not repeated.
    tick(&app.state).await.unwrap();
    deliver_pending(&app.state).await;
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);
    assert_eq!(hook.count(), 1);
    drain(&app).await;
}

#[tokio::test]
async fn a_report_that_was_written_and_not_delivered_is_not_completed() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let output = make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Undelivered", 2).await;
    tick(&app.state).await.unwrap();
    let execution = run_to(&app, duty.agent, "succeeded").await;
    tick(&app.state).await.unwrap();
    assert_eq!(only_work(&app, &duty).await["state"], "active");

    // The delivery gave up. Nothing was received as far as the control plane knows.
    let dead = sqlx::query(
        "UPDATE output_deliveries SET status = 'dead', last_error = 'receiver unreachable' \
         WHERE output_id = $1 AND execution_id = $2",
    )
    .bind(output.id)
    .bind(execution)
    .execute(app.store.pool())
    .await
    .unwrap();
    assert_eq!(dead.rows_affected(), 1);
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "failed");
    assert!(
        body["work"]["reason"]
            .as_str()
            .unwrap()
            .contains("its delivery did not succeed (dead)"),
        "{body}"
    );
    // Not tried again although an attempt was left: a second run is a second report.
    tick(&app.state).await.unwrap();
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);
    assert_eq!(hook.count(), 0);
    drain(&app).await;
}

#[tokio::test]
async fn a_report_with_no_output_to_deliver_it_is_refused_before_anything_runs() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    // An output for another agent only: none covers this report's agent.
    let hook = start_hook().await;
    let other = make_output(&app, &hook, "webhook").await;
    sqlx::query("UPDATE outputs SET agent_ids = ARRAY[$2] WHERE id = $1")
        .bind(other.id)
        .bind(app.agent_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let duty = admitted(&app, "Nowhere to go", 2).await;
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "failed");
    assert!(
        body["work"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("no enabled output delivers this agent's successful runs"),
        "{body}"
    );
    assert!(runs_of(&app, duty.agent).await.is_empty());
    drain(&app).await;
}

#[tokio::test]
async fn a_failed_run_is_tried_again_within_the_budget_and_then_fails() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Twice", 2).await;
    tick(&app.state).await.unwrap();
    run_to(&app, duty.agent, "failed").await;
    tick(&app.state).await.unwrap();
    let item = only_work(&app, &duty).await;
    assert_eq!(item["state"], "waiting", "{item}");
    assert!(
        item["reason"]
            .as_str()
            .unwrap()
            .contains("the run ended as failed: the model gave up"),
        "{item}"
    );
    // Nothing runs before its time.
    tick(&app.state).await.unwrap();
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);

    // Its time comes: a second attempt, a second execution with its own key.
    sqlx::query("UPDATE work_items SET next_at = now() - interval '1 second' WHERE id = $1")
        .bind(item["id"].as_str().unwrap().parse::<Uuid>().unwrap())
        .execute(app.store.pool())
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    let runs = runs_of(&app, duty.agent).await;
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(runs[1].2.as_deref().unwrap().ends_with(":2"), "{runs:?}");
    run_to(&app, duty.agent, "failed").await;
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "failed");
    assert_eq!(body["work"]["attempts"], 2);
    tick(&app.state).await.unwrap();
    assert_eq!(runs_of(&app, duty.agent).await.len(), 2);
    assert_eq!(hook.count(), 0);
    drain(&app).await;
}

/// #997: work whose time came is queued also in a pass that could not follow all other
/// work. Only taking back lost leases has to wait for a complete pass.
#[tokio::test]
async fn due_work_is_queued_while_other_work_cannot_be_followed() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let due = admitted(&app, "Due", 2).await;
    tick(&app.state).await.unwrap();
    run_to(&app, due.agent, "failed").await;
    tick(&app.state).await.unwrap();
    let waiting = only_work(&app, &due).await;
    assert_eq!(waiting["state"], "waiting", "{waiting}");
    let stuck = admitted(&app, "Stuck", 2).await;
    tick(&app.state).await.unwrap();
    let followed = only_work(&app, &stuck).await;
    assert_eq!(followed["state"], "active", "{followed}");

    let pool = app.store.pool();
    sqlx::query("UPDATE work_items SET next_at = now() - interval '1 second' WHERE id = $1")
        .bind(waiting["id"].as_str().unwrap().parse::<Uuid>().unwrap())
        .execute(pool)
        .await
        .unwrap();
    // The lease of the other work cannot be renewed.
    let stuck_id = followed["id"].as_str().unwrap();
    let failing = format!("fail_renewal_{}", stuck_id.replace('-', "_"));
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION {failing}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           IF NEW.id = '{stuck_id}' THEN \
             RAISE EXCEPTION 'too many connections' USING ERRCODE = '53300'; \
           END IF; RETURN NEW; END $$; \
         CREATE TRIGGER {failing} BEFORE UPDATE ON work_items \
           FOR EACH ROW EXECUTE FUNCTION {failing}();"
    )))
    .execute(pool)
    .await
    .unwrap();
    let ticked = tick(&app.state).await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER {failing} ON work_items; DROP FUNCTION {failing}();"
    )))
    .execute(pool)
    .await
    .unwrap();
    ticked.unwrap();
    assert_eq!(runs_of(&app, due.agent).await.len(), 2, "tried again");
    drain(&app).await;
}

#[tokio::test]
async fn a_dispatcher_that_died_after_creating_the_run_finds_the_same_run_again() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Crash", 2).await;
    tick(&app.state).await.unwrap();
    let item = only_work(&app, &duty).await;
    let work_id: Uuid = item["id"].as_str().unwrap().parse().unwrap();
    let first = runs_of(&app, duty.agent).await;
    assert_eq!(first.len(), 1);

    // As if the replica died after the execution was created and before the attempt
    // recorded it, and its lease then ran out.
    sqlx::query(
        "UPDATE work_attempts SET execution_id = NULL, started_at = NULL \
         WHERE work_id = $1 AND result IS NULL",
    )
    .bind(work_id)
    .execute(app.store.pool())
    .await
    .unwrap();
    // A claim that is still within its lease is left alone.
    tick(&app.state).await.unwrap();
    assert_eq!(only_work(&app, &duty).await["state"], "active");
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);

    sqlx::query("UPDATE work_items SET lease_until = now() - interval '1 second' WHERE id = $1")
        .bind(work_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    // Taken back, claimed again, and bound to the run that already exists.
    let runs = runs_of(&app, duty.agent).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "active", "{body}");
    assert_eq!(body["work"]["attempts"], 1, "the lost claim is not counted");
    let attempts = body["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2, "{body}");
    assert_eq!(attempts[0]["result"], "lease_lost");
    assert_eq!(attempts[1]["executionId"], json!(runs[0].0));

    // The API was away for longer than a lease while the run went on. The attempt
    // has started something, so losing it would leave the work uncertain: the pass
    // renews what it can still follow before it takes anything back.
    sqlx::query("UPDATE work_items SET lease_until = now() - interval '1 hour' WHERE id = $1")
        .bind(work_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "active", "{body}");
    assert_eq!(body["attempts"].as_array().unwrap().len(), 2, "{body}");
    let renewed: bool =
        sqlx::query_scalar("SELECT lease_until > now() FROM work_items WHERE id = $1")
            .bind(work_id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert!(renewed);

    // Two replicas ticking at once still leave one run and one delivery.
    let (a, b) = tokio::join!(tick(&app.state), tick(&app.state));
    a.unwrap();
    b.unwrap();
    run_to(&app, duty.agent, "succeeded").await;
    let (a, b) = tokio::join!(tick(&app.state), tick(&app.state));
    a.unwrap();
    b.unwrap();
    deliver_to(&app, &hook).await;
    let (a, b) = tokio::join!(tick(&app.state), tick(&app.state));
    a.unwrap();
    b.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "completed", "{body}");
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);
    assert_eq!(hook.count(), 1);
    drain(&app).await;
}

#[tokio::test]
async fn cancelled_work_stops_its_run_and_a_cancelled_run_cancels_its_work() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;

    // Cancelling the work asks the run to stop; the run's end settles the work.
    let duty = admitted(&app, "Stop the work", 2).await;
    tick(&app.state).await.unwrap();
    let work_id: Uuid = only_work(&app, &duty).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let execution = runs_of(&app, duty.agent).await[0].0;
    app.store
        .cancel_work(app.org_id, work_id, Some("not needed"), Some("test"))
        .await
        .unwrap();
    assert_eq!(only_work(&app, &duty).await["state"], "active");
    tick(&app.state).await.unwrap();
    // It was still queued, so the request ends it at once.
    assert_eq!(runs_of(&app, duty.agent).await[0].1, "cancelled");
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled");
    assert_eq!(body["attempts"][0]["executionId"], json!(execution));

    // Cancelling the run itself cancels the work instead of queueing it again.
    let duty = admitted(&app, "Stop the run", 2).await;
    tick(&app.state).await.unwrap();
    let execution = runs_of(&app, duty.agent).await[0].0;
    app.store
        .request_execution_cancel(app.org_id, execution)
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled");
    tick(&app.state).await.unwrap();
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);
    assert_eq!(hook.count(), 0);
    drain(&app).await;
}

/// A cancelled run whose worker is replaced before it confirmed the cancel is cancelled,
/// not failed: a failure would start the work again.
#[tokio::test]
async fn cancelled_work_stays_cancelled_when_its_worker_restarts() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Lose the worker", 2).await;
    tick(&app.state).await.unwrap();
    let execution = runs_of(&app, duty.agent).await[0].0;
    let (token, worker_id) = worker(&app, "restarting").await;
    while claim_as(&app, &token, &worker_id).await != Some(execution) {}
    app.store
        .mark_execution_running(execution, None)
        .await
        .unwrap();
    let beat = |active: Vec<Uuid>| {
        let request = worker_request(
            "POST",
            "/api/v1/worker/heartbeat",
            &token,
            Some(json!({
                "workerId": worker_id, "harnesses": ["mock"], "target": "local",
                "bootId": Uuid::now_v7(), "startedAt": chrono::Utc::now(),
                "activeExecutionIds": active,
            })),
        );
        send(&app.router, request)
    };
    assert_eq!(beat(vec![execution]).await.0, StatusCode::NO_CONTENT);
    app.store
        .request_execution_cancel(app.org_id, execution)
        .await
        .unwrap();
    assert_eq!(beat(vec![]).await.0, StatusCode::NO_CONTENT);

    let run = app
        .store
        .get_execution(app.org_id, execution)
        .await
        .unwrap();
    assert_eq!((run.status.as_str(), run.error), ("cancelled", None));
    let events = app
        .store
        .list_execution_events(app.org_id, execution, 0, 100)
        .await
        .unwrap();
    let last = events.last().unwrap();
    assert!(
        last.message.starts_with("execution cancelled"),
        "{}",
        last.message
    );
    assert!(last.data.get("code").is_none(), "{}", last.data);

    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled");
    tick(&app.state).await.unwrap();
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);
}

#[tokio::test]
async fn work_is_checked_again_when_it_starts() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Paused meanwhile", 2).await;
    // Admitted while active; paused before the dispatcher came to it.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/responsibilities/{}/pause", duty.id),
            &duty.token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "failed");
    assert_eq!(body["work"]["reason"], "responsibility_paused");
    assert!(runs_of(&app, duty.agent).await.is_empty());
    drain(&app).await;
}

#[tokio::test]
async fn the_run_of_a_report_is_given_only_what_its_contract_names() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "narrow").await;
    let named = private_github_connection(&app, owner.id, "Named").await;
    let unnamed = private_github_connection(&app, owner.id, "Unnamed").await;
    // The agent may write and holds two connections, at a level that allows writes.
    let agent = agent(
        &app,
        owner.id,
        json!([
            { "connector": "github", "connectionId": named,
              "capabilities": ["issues.list", "issues.get", "issues.comment"] },
            { "connector": "github", "connectionId": unnamed,
              "capabilities": ["issues.list", "issues.create"] },
        ]),
        4,
    )
    .await;
    let spec = with(
        delivered("Narrow", agent, &[named], owner.id),
        "/actions",
        json!([{ "capability": "github.issues.list", "effect": "read", "approvalRequired": false }]),
    );
    let (status, body) = create(&app, &token, spec).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(occurrence(&app, id_of(&body)).await, "work_admitted");
    tick(&app.state).await.unwrap();
    let items = work(&app, &token, id_of(&body)).await;
    assert_eq!(items[0]["state"], "active", "{items:?}");

    let (worker_token, worker_id) = worker(&app, "narrow").await;
    // A run that uses a brokered connector goes to a worker that serves it.
    let (status, claimed) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/claim",
            &worker_token,
            Some(json!({
                "workerId": worker_id, "harnesses": ["mock"], "target": "local",
                "connectors": ["github"], "guarantees": current_guarantees(),
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{claimed}");
    let execution: Uuid = claimed["execution"]["execution"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{claimed}"))
        .parse()
        .unwrap();
    // The claim already carries the narrowed context.
    assert_eq!(
        claimed["execution"]["spec"]["connectors"][0]["capabilities"],
        json!(["issues.list"]),
        "{claimed}"
    );
    let (status, context) = send(
        &app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{execution}/context"),
            &worker_token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{context}");
    // One binding, one capability, and a level at which every write is denied.
    assert_eq!(
        context["spec"]["connectors"],
        json!([{ "connector": "github", "connectionId": named, "capabilities": ["issues.list"] }]),
        "{context}"
    );
    assert_eq!(context["spec"]["autonomy"]["level"], 2, "{context}");
    let grants = context["grants"].as_array().unwrap();
    assert_eq!(grants.len(), 1, "{context}");
    assert_eq!(grants[0]["capability"], "issues.list");
    assert_eq!(grants[0]["effect"], "read");
    assert_eq!(grants[0]["connectionId"], json!(named));
    for grant in grants {
        assert_eq!(
            orbit_domain::evaluate_capability(
                orbit_domain::AutonomyLevel::from_level(2).unwrap(),
                orbit_domain::ApprovalMode::Auto,
                "issues.comment",
                orbit_domain::CapabilityEffect::Write,
                &[serde_json::from_value(grant.clone()).unwrap()],
            ),
            orbit_domain::PolicyDecision::Deny
        );
    }

    // The worker is handed the credential of the connection the contract names, and
    // not of the other one the agent holds.
    for (connection, expected) in [(named, StatusCode::OK), (unnamed, StatusCode::FORBIDDEN)] {
        let (status, body) = send(
            &app.router,
            worker_request(
                "GET",
                &format!("/api/v1/worker/connections/{connection}?executionId={execution}"),
                &worker_token,
                None,
            ),
        )
        .await;
        assert_eq!(status, expected, "{connection}: {}", body["error"]);
    }

    // Callers cannot use the dispatcher's key prefix for a run of their own.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agents/{agent}/executions"),
            &token,
            json!({ "task": "mine", "idempotencyKey": format!("work:{}:1", Uuid::now_v7()) }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    // The connection is taken away while the run goes on: its credential is refused
    // at the next request, with the reason.
    sqlx::query("DELETE FROM connections WHERE id = $1")
        .bind(named)
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/connections/{named}?executionId={execution}"),
            &worker_token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("connection_missing"),
        "{body}"
    );

    // An execution that carries a contract this build does not run is refused when
    // its context is built: it is never handed the agent's own grants instead.
    let mut contract: Value =
        sqlx::query_scalar("SELECT input->'workContract' FROM executions WHERE id = $1")
            .bind(execution)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    contract["evidence"] = json!([{ "id": "report", "evaluator": "resource_read.v1" }]);
    sqlx::query(
        "UPDATE executions SET input = jsonb_set(input, '{workContract}', $2) WHERE id = $1",
    )
    .bind(execution)
    .bind(&contract)
    .execute(app.store.pool())
    .await
    .unwrap();
    let (status, refused) = send(
        &app.router,
        worker_request(
            "GET",
            &format!("/api/v1/worker/executions/{execution}/context"),
            &worker_token,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("this build does not run work contracts"),
        "{refused}"
    );
    let _ = work_runs::HOLDER;
    drain(&app).await;
}

/// One of the work controls, as `token`.
async fn control(
    app: &TestApp,
    token: &str,
    duty: &Duty,
    work_id: &str,
    action: &str,
    body: Value,
) -> (StatusCode, Value) {
    send(
        &app.router,
        auth_post(
            &format!(
                "/api/v1/responsibilities/{}/work/{work_id}/{action}",
                duty.id
            ),
            token,
            body,
        ),
    )
    .await
}

#[tokio::test]
async fn work_is_cancelled_reconciled_and_reopened_over_http_by_who_may_change_it() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;

    // Who may: not a caller who can only read, and not another user.
    let duty = admitted(&app, "Controls", 2).await;
    let id = only_work(&app, &duty).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let owner = owner_user(&app).await;
    let reader =
        token_with_scopes(&app.store, app.org_id, owner.id, "reader", &["agents:read"]).await;
    let other = operator(&app, &format!("other-{}@example.test", Uuid::now_v7())).await;
    let other_token = token_for(&app.store, app.org_id, other.id, "other").await;
    for action in ["cancel", "reopen"] {
        let (status, body) = control(&app, &reader, &duty, &id, action, json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{action}: {body}");
        // Somebody who may not see the responsibility is not told that it exists.
        let (status, body) = control(&app, &other_token, &duty, &id, action, json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action}: {body}");
    }
    let (status, body) = control(
        &app,
        &other_token,
        &duty,
        &id,
        "reconcile",
        json!({ "found": "nothing", "reason": "I say so" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(only_work(&app, &duty).await["state"], "queued");
    // Work of another responsibility is not reached through this one.
    let elsewhere = admitted(&app, "Elsewhere", 2).await;
    let (status, body) = control(&app, &duty.token, &elsewhere, &id, "cancel", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // Queued work is cancelled at once, and only failed or cancelled work reopens.
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &id,
        "cancel",
        json!({ "reason": "not this week" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled");
    let last = body["transitions"].as_array().unwrap().last().unwrap();
    assert_eq!(last["reason"], "not this week");
    assert_eq!(last["actor"], json!(format!("user:{}", owner.id)));
    let (status, body) = control(&app, &duty.token, &duty, &id, "cancel", json!({})).await;
    assert_envelope(status, &body, StatusCode::CONFLICT, "conflict");
    let (status, body) = control(&app, &duty.token, &duty, &id, "reopen", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["work"]["state"], "queued", "{body}");
    assert_eq!(body["work"]["attempts"], 0);
    let (status, body) = control(&app, &duty.token, &duty, &id, "reopen", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // It runs. The API's lease is taken back while the run goes on, which is what
    // makes work uncertain: nobody knows what the attempt did.
    tick(&app.state).await.unwrap();
    let first = runs_of(&app, duty.agent).await;
    assert_eq!(first.len(), 1, "{first:?}");
    let work_id: Uuid = id.parse().unwrap();
    // Not uncertain yet: there is nothing to reconcile.
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &id,
        "reconcile",
        json!({ "found": "nothing", "reason": "checked the receiver" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    sqlx::query("UPDATE work_items SET lease_until = now() - interval '1 second' WHERE id = $1")
        .bind(work_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    app.store.recover_work(Some(app.org_id)).await.unwrap();
    assert_eq!(only_work(&app, &duty).await["state"], "uncertain");
    // Uncertain work is not run again, whatever ticks.
    tick(&app.state).await.unwrap();
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);

    // A reason is required, and nothing is said about a run that is still going.
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &id,
        "reconcile",
        json!({ "found": "nothing", "reason": "  " }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &id,
        "reconcile",
        json!({ "found": "nothing", "reason": "checked the receiver" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("has not ended"),
        "{body}"
    );
    // Cancelling uncertain work does not release it.
    let (status, body) = control(&app, &duty.token, &duty, &id, "cancel", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["work"]["state"], "uncertain", "{body}");
    assert_eq!(body["work"]["cancelRequested"], true);

    // The run ends. Nothing was changed, and a cancel was asked for: cancelled.
    app.store
        .request_execution_cancel(app.org_id, first[0].0)
        .await
        .unwrap();
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &id,
        "reconcile",
        json!({ "found": "nothing", "reason": "the receiver has no report from this run" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled");

    // Opened again, it starts a new run: not the run of the round before.
    let (status, body) = control(&app, &duty.token, &duty, &id, "reopen", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();
    let runs = runs_of(&app, duty.agent).await;
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[1].1, "queued");
    assert!(runs[1].2.as_deref().unwrap().ends_with(":2"), "{runs:?}");

    // Cancelling work under attempt stops its run; the run's end settles it.
    let (status, body) = control(&app, &duty.token, &duty, &id, "cancel", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["work"]["state"], "active", "{body}");
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "cancelled", "{body}");
    assert_eq!(runs_of(&app, duty.agent).await[1].1, "cancelled");

    // Every control is in the audit log.
    let actions: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM audit_logs WHERE org_id = $1 AND target_id = $2 ORDER BY created_at, id",
    )
    .bind(app.org_id)
    .bind(work_id)
    .fetch_all(app.store.pool())
    .await
    .unwrap();
    assert_eq!(
        actions,
        [
            "work.cancel_requested",
            "work.reopened",
            "work.cancel_requested",
            "work.reconciled",
            "work.reopened",
            "work.cancel_requested",
        ],
    );
    assert_eq!(hook.count(), 0);
    drain(&app).await;
}

/// A claim as the store receives it. `credits_narrowing` is whether the API serving
/// it adds what only an API that narrows runs to their contract adds.
async fn claim_like(
    app: &TestApp,
    worker_id: &str,
    credits_narrowing: bool,
) -> Option<orbit_store::models::ExecutionRecord> {
    let mut guarantees = orbit_domain::guarantees::WorkerGuarantees::entries(
        serde_json::from_value(current_guarantees()).ok().as_ref(),
    );
    if credits_narrowing {
        guarantees.push(orbit_domain::guarantees::CONTROL_PLANE_NARROWS.to_owned());
    }
    app.store
        .claim_next_queued_declared(orbit_store::executions::WorkerClaim {
            org_id: app.org_id,
            worker_id,
            harnesses: &["mock".to_string()],
            target: "local",
            agent_ids: &[],
            profile_scoped: false,
            team_id: None,
            token_id: None,
            connectors: &[],
            version: None,
            tools: &[],
            guarantees: &guarantees,
            declaration: None,
        })
        .await
        .unwrap()
}

/// Release 0.41.1 and earlier read no requirement on an execution: their claims take
/// any queued row. What stops them is in the database (migration 0111): a statement
/// that takes a run from a work contract out of the queue has to write
/// `narrowing_claimed_at`, and theirs do not. The three statements below are the
/// ones of 0.41.1 that set an execution `dispatched`, with their own SET lists.
#[tokio::test]
async fn a_release_that_knows_no_work_contract_cannot_take_its_run_out_of_the_queue() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Release before", 2).await;
    tick(&app.state).await.unwrap();
    let runs = runs_of(&app, duty.agent).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = runs[0].0;
    let token: Uuid = sqlx::query_scalar("SELECT id FROM worker_tokens WHERE org_id = $1 LIMIT 1")
        .bind(app.org_id)
        .fetch_optional(app.store.pool())
        .await
        .unwrap()
        .unwrap_or_else(Uuid::now_v7);
    // `claim_next_queued` (the id is given here; its WHERE picks the oldest row).
    const POLL: &str = "UPDATE executions \
         SET status = 'dispatched', worker_id = $2, worker_token_id = $3, worker_version = $4, \
             started_at = COALESCE(started_at, now()), updated_at = now() \
         WHERE id = (SELECT id FROM executions WHERE id = $1 AND status = 'queued' \
                     FOR UPDATE SKIP LOCKED) \
         RETURNING id";
    // `claim_execution`.
    const BY_ID: &str = "UPDATE executions \
         SET status = 'dispatched', worker_id = $2, started_at = COALESCE(started_at, now()), \
             updated_at = now() \
         WHERE id = $1 AND status = 'queued' RETURNING id";
    // The claim of a worker launched for one execution.
    const LAUNCHED: &str = "UPDATE executions \
         SET status = 'dispatched', worker_id = $2, worker_token_id = $3, \
             started_at = COALESCE(started_at, now()), updated_at = now() \
         WHERE id = $1 AND status = 'queued' RETURNING id";
    let earlier = |execution: Uuid| {
        let pool = app.store.pool().clone();
        async move {
            let mut taken = Vec::new();
            let poll: Option<Uuid> = sqlx::query_scalar(POLL)
                .bind(execution)
                .bind("earlier")
                .bind(token)
                .bind("0.41.1")
                .fetch_optional(&pool)
                .await
                .unwrap();
            taken.extend(poll.map(|_| "poll"));
            let by_id: Option<Uuid> = sqlx::query_scalar(BY_ID)
                .bind(execution)
                .bind("earlier")
                .fetch_optional(&pool)
                .await
                .unwrap();
            taken.extend(by_id.map(|_| "by id"));
            let launched: Option<Uuid> = sqlx::query_scalar(LAUNCHED)
                .bind(execution)
                .bind("earlier")
                .bind(token)
                .fetch_optional(&pool)
                .await
                .unwrap();
            taken.extend(launched.map(|_| "launched"));
            taken
        }
    };
    let status = |execution: Uuid| {
        let pool = app.store.pool().clone();
        async move {
            sqlx::query_as::<_, (String, Option<String>)>(
                "SELECT status, worker_id FROM executions WHERE id = $1",
            )
            .bind(execution)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    // None of them takes the run, and the row is as it was.
    assert_eq!(earlier(run).await, Vec::<&str>::new());
    assert_eq!(status(run).await, ("queued".to_string(), None));

    // An ordinary run is taken by them exactly as before.
    let ordinary = new_execution(&app, app.agent_id).await;
    assert_eq!(earlier(ordinary).await, ["poll"]);
    end_execution(app.store.pool(), ordinary, "failed").await;

    // This release takes the run, and gives it back to the queue (a worker that
    // went away). The earlier release still does not take it: a mark left by this
    // release's claim does not let another statement through.
    let claimed = claim_like(&app, "this-release", true)
        .await
        .expect("the run");
    assert_eq!(claimed.id, run);
    assert!(app
        .store
        .release_claimed_execution(run, "this-release")
        .await
        .unwrap());
    assert_eq!(status(run).await, ("queued".to_string(), None));
    assert_eq!(earlier(run).await, Vec::<&str>::new());
    assert_eq!(status(run).await.0, "queued");

    // The other two claims of this release take it too.
    let by_id = app
        .store
        .claim_execution(run, "this-release")
        .await
        .unwrap();
    assert_eq!(by_id.map(|execution| execution.id), Some(run));
    assert!(app
        .store
        .release_claimed_execution(run, "this-release")
        .await
        .unwrap());

    // It can still be cancelled or fail while queued: the limit is on being served.
    end_execution(app.store.pool(), run, "cancelled").await;
    assert_eq!(status(run).await.0, "cancelled");
    drain(&app).await;
}

/// A run this release claimed is not served by release 0.41.1 or earlier, which
/// narrow nothing. Every worker route of those releases that takes an execution
/// first compares `executions.worker_token_id` with the caller's token and answers
/// 404 when they differ. For a run from a work contract that column holds a value no
/// token has (migration 0112), and the token that claimed it is kept where only this
/// release reads it. The statements below are the ones 0.41.1 reads the token with.
#[tokio::test]
async fn a_release_that_knows_no_work_contract_is_refused_the_calls_of_a_claimed_run() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Calls before", 2).await;
    tick(&app.state).await.unwrap();
    let runs = runs_of(&app, duty.agent).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = runs[0].0;
    let pool = app.store.pool().clone();
    let (token, worker_id) = worker(&app, "calls").await;
    let claim = || async {
        let (status, body) = send(
            &app.router,
            worker_request(
                "POST",
                "/api/v1/worker/claim",
                &token,
                Some(json!({ "workerId": worker_id, "harnesses": ["mock"], "target": "local" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["execution"]["execution"]["id"].clone()
    };
    let columns = |execution: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<Uuid>, Option<Uuid>)>(
                "SELECT worker_token_id, contract_worker_token_id FROM executions WHERE id = $1",
            )
            .bind(execution)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(claim().await, json!(run));

    // What an earlier release finds where it looks for the token: not the caller's,
    // and not empty (an empty one is its path for rows from before tokens were bound).
    let (seen, kept) = columns(run).await;
    let real = kept.expect("the token that claimed it");
    let tokens: i64 = sqlx::query_scalar("SELECT count(*) FROM worker_tokens WHERE id = $1")
        .bind(real)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tokens, 1);
    assert_eq!(seen, Some(Uuid::nil()));
    let no_such: i64 = sqlx::query_scalar("SELECT count(*) FROM worker_tokens WHERE id = $1")
        .bind(Uuid::nil())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(no_such, 0);
    // `ensure_execution` of 0.41.1: `Some(bound) if bound != auth.token_id => 404`.
    let bound: Option<Uuid> =
        sqlx::query_scalar("SELECT worker_token_id FROM executions WHERE id = $1")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(bound.is_some_and(|bound| bound != real));
    // Its read of a cancel request, by token.
    let cancel: Option<bool> = sqlx::query_scalar(
        "SELECT cancel_requested FROM executions WHERE id = $1 AND org_id = $2 AND worker_token_id = $3",
    )
    .bind(run)
    .bind(app.org_id)
    .bind(real)
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(cancel, None);
    // Its renewal of the worker's leases, by token.
    let renewed: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE executions SET last_execution_heartbeat_at = now() \
         WHERE org_id = $1 AND worker_id = $2 AND worker_token_id = $3 AND id = ANY($4) \
           AND status IN ('dispatched', 'running', 'awaiting_approval') RETURNING id",
    )
    .bind(app.org_id)
    .bind(&worker_id)
    .bind(real)
    .bind(vec![run])
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(renewed.is_empty());
    // Its statement that binds a token to an execution does not open the row either.
    sqlx::query("UPDATE executions SET worker_token_id = $2 WHERE id = $1")
        .bind(run)
        .bind(real)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(columns(run).await, (Some(Uuid::nil()), Some(real)));

    // This release serves the same worker: the token it compares is the real one.
    assert_eq!(
        app.store
            .get_execution_with_worker_token(run)
            .await
            .unwrap()
            .1,
        Some(real)
    );
    let base = format!("/api/v1/worker/executions/{run}");
    let (status, context) = send(
        &app.router,
        worker_request("GET", &format!("{base}/context"), &token, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{context}");
    let (status, body) = send(
        &app.router,
        worker_request("GET", &format!("{base}/cancel"), &token, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Another worker's token is refused here as before.
    let (other, _) = worker(&app, "calls-other").await;
    let (status, _) = send(
        &app.router,
        worker_request("GET", &format!("{base}/context"), &other, None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Given back to the queue, the row holds no token at all.
    assert!(app
        .store
        .release_claimed_execution(run, &worker_id)
        .await
        .unwrap());
    assert_eq!(columns(run).await, (None, None));
    end_execution(&pool, run, "cancelled").await;

    // An ordinary run is bound as it always was, for every release.
    let ordinary = new_execution(&app, app.agent_id).await;
    assert_eq!(claim().await, json!(ordinary));
    assert_eq!(columns(ordinary).await, (Some(real), None));
    end_execution(&pool, ordinary, "failed").await;
    drain(&app).await;
}

#[tokio::test]
async fn an_api_replica_from_before_the_narrowing_cannot_claim_a_run_from_a_work_contract() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Mixed versions", 2).await;
    tick(&app.state).await.unwrap();
    let runs = runs_of(&app, duty.agent).await;
    assert_eq!(runs.len(), 1, "{runs:?}");

    // The requirement is written with the execution.
    let required: Vec<String> =
        sqlx::query_scalar("SELECT required_guarantees FROM executions WHERE id = $1")
            .bind(runs[0].0)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(required, [orbit_domain::guarantees::CONTROL_PLANE_NARROWS]);
    // A report writes nothing. The run also carries a fixed autonomy in its input,
    // which the worker applies, so its tool broker denies writes whichever replica
    // answered its calls.
    let input: Value = sqlx::query_scalar("SELECT input FROM executions WHERE id = $1")
        .bind(runs[0].0)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    let mut autonomy = orbit_domain::AutonomySpec {
        level: 5,
        ..Default::default()
    };
    orbit_domain::apply_run_autonomy(&mut autonomy, &input);
    assert!(autonomy.level <= 2, "{input}");

    // An earlier API replica credits a worker with everything a worker can declare
    // and nothing more. That is what it passes to the same claim statement, and the
    // run stays queued: it is not served without the narrowing.
    assert!(claim_like(&app, "served-by-earlier-api", false)
        .await
        .is_none());
    assert_eq!(runs_of(&app, duty.agent).await[0].1, "queued");

    // An ordinary run carries no such requirement, so the earlier replica still
    // serves everything it served before.
    let other = new_execution(&app, app.agent_id).await;
    let claimed = claim_like(&app, "served-by-earlier-api", false)
        .await
        .expect("an ordinary run");
    assert_eq!(claimed.id, other);
    assert!(claimed.required_guarantees.is_empty());
    end_execution(app.store.pool(), other, "failed").await;

    // This release's API takes it, over HTTP, with a worker that declares nothing.
    let (token, worker_id) = worker(&app, "current").await;
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/claim",
            &token,
            Some(json!({ "workerId": worker_id, "harnesses": ["mock"], "target": "local" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["execution"]["execution"]["id"],
        json!(runs[0].0),
        "{body}"
    );
    // A worker started for that one execution reads its context without declaring
    // anything either: what the control plane owes is not asked of the worker.
    let request = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/worker/executions/{}/context", runs[0].0))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(&app.router, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    drain(&app).await;
}

/// A request for a delivered report by `agent`.
fn asked(name: &str, agent: Uuid) -> Value {
    json!({
        "name": name,
        "actor": { "kind": "agent", "id": agent },
        "goal": { "kind": "report", "title": name, "sections": ["Failed runs"], "windowHours": 72 },
        "evidence": [{ "id": "delivery", "evaluator": "output_delivered.v1" }],
        "attempts": 2,
        "minutesPerAttempt": 15
    })
}

async fn ask(app: &TestApp, token: &str, key: &str, request: Value) -> (StatusCode, Value) {
    send(
        &app.router,
        auth_post(
            "/api/v1/work",
            token,
            json!({ "key": key, "request": request }),
        ),
    )
    .await
}

async fn work_at(app: &TestApp, token: &str, id: &str) -> (StatusCode, Value) {
    send(&app.router, auth_get(&format!("/api/v1/work/{id}"), token)).await
}

#[tokio::test]
async fn a_task_asked_for_once_runs_without_a_responsibility_and_asking_twice_is_asking_once() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "asks").await;
    let agent = agent(&app, owner.id, json!([]), 2).await;
    let key = format!("failed-runs-{}", Uuid::now_v7());

    // What is refused before anything is stored.
    let reader =
        token_with_scopes(&app.store, app.org_id, owner.id, "reader", &["agents:read"]).await;
    let (status, body) = ask(&app, &reader, &key, asked("Asked", agent)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let other = operator(&app, &format!("asks-{}@example.test", Uuid::now_v7())).await;
    let (status, body) = ask(
        &app,
        &token,
        &key,
        with_field(asked("Asked", agent), "requestedBy", json!(other.id)),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "request.requestedBy");
    // A team that does not exist is not taken.
    let (status, body) = ask(
        &app,
        &token,
        &key,
        with_field(
            asked("Asked", agent),
            "actor",
            json!({ "kind": "team", "id": Uuid::now_v7() }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = ask(&app, &token, "", asked("Asked", agent)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["details"][0]["path"], "key");
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM work_items WHERE owner_user_id = $1 AND request IS NOT NULL AND title = 'Asked'")
        .bind(owner.id)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert_eq!(stored, 0);

    // Asked twice at the same moment, and once more: one piece of work.
    let (first, second) = tokio::join!(
        ask(&app, &token, &key, asked("Asked", agent)),
        ask(&app, &token, &key, asked("Asked", agent)),
    );
    let mut statuses = [first.0, second.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CREATED]);
    let id = first.1["work"]["id"].as_str().unwrap().to_owned();
    assert_eq!(second.1["work"]["id"], json!(id));
    let (status, again) = ask(&app, &token, &key, asked("Asked", agent)).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["work"]["id"], json!(id));
    // The same key for something else is not the same request.
    let (status, body) = ask(&app, &token, &key, asked("Something else", agent)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let work = &first.1["work"];
    assert_eq!(work["state"], "queued", "{work}");
    assert_eq!(work["sourceRef"]["kind"], "manual");
    assert_eq!(work["ownerUserId"], json!(owner.id));
    assert!(work["responsibilityId"].is_null());
    assert_eq!(work["request"]["requestedBy"], json!(owner.id));
    assert_eq!(work["maxAttempts"], 2);

    // Somebody else neither sees it nor steers it; it is in the asker's list.
    let other_token = token_for(&app.store, app.org_id, other.id, "other").await;
    assert_eq!(
        work_at(&app, &other_token, &id).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/work/{id}/cancel"),
            &other_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, listed) = send(
        &app.router,
        auth_get("/api/v1/work?state=queued", &other_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(listed
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["id"] != json!(id)));
    let (_, listed) = send(&app.router, auth_get("/api/v1/work?state=queued", &token)).await;
    assert!(listed
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["id"] == json!(id)));

    // The dispatcher starts one ordinary execution from the frozen request.
    tick(&app.state).await.unwrap();
    let runs = runs_of(&app, agent).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].2.as_deref(), Some(format!("work:{id}:1").as_str()));
    let (input, source, requested_by, required): (Value, String, Option<Uuid>, Vec<String>) =
        sqlx::query_as(
            "SELECT input, trigger_source, requested_by, required_guarantees FROM executions WHERE id = $1",
        )
        .bind(runs[0].0)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert_eq!(source, "manual");
    assert_eq!(requested_by, Some(owner.id));
    assert_eq!(required, [orbit_domain::guarantees::CONTROL_PLANE_NARROWS]);
    assert_eq!(input["workContract"]["source"]["kind"], "manual");
    assert!(input["workContract"]["authority"]
        .get("responsibility")
        .is_none());
    assert_eq!(input["provenance"]["source"], "request");
    assert!(input["payload"]["responsibilityId"].is_null());

    // It completes on the delivery, like any report.
    assert_eq!(run_to(&app, agent, "succeeded").await, runs[0].0);
    tick(&app.state).await.unwrap();
    deliver_to(&app, &hook).await;
    tick(&app.state).await.unwrap();
    let (status, body) = work_at(&app, &token, &id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["work"]["outcome"], "completed", "{body}");
    assert_eq!(runs_of(&app, agent).await.len(), 1);
    // Asking again after it settled is still the same work.
    let (status, again) = ask(&app, &token, &key, asked("Asked", agent)).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["work"]["outcome"], "completed");
    drain(&app).await;
}

#[tokio::test]
async fn what_the_requester_may_do_is_checked_again_when_asked_work_starts() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "asks").await;
    let agent = agent(&app, owner.id, json!([]), 2).await;
    let key = format!("later-{}", Uuid::now_v7());
    let (status, body) = ask(&app, &token, &key, asked("Later", agent)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["work"]["id"].as_str().unwrap().to_owned();

    // The agent is paused between the asking and the start: nothing runs.
    sqlx::query("UPDATE agents SET status = 'paused' WHERE id = $1")
        .bind(agent)
        .execute(app.store.pool())
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    let (_, body) = work_at(&app, &token, &id).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "failed");
    assert_eq!(body["work"]["reason"], "actor_inactive");
    assert!(runs_of(&app, agent).await.is_empty());

    // A request that was changed in the database after it was admitted is not run.
    sqlx::query("UPDATE agents SET status = 'active' WHERE id = $1")
        .bind(agent)
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, body) = send(
        &app.router,
        auth_post(&format!("/api/v1/work/{id}/reopen"), &token, json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::query(
        "UPDATE work_items SET request = jsonb_set(request, '{attempts}', '9') WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(app.store.pool())
    .await
    .unwrap();
    tick(&app.state).await.unwrap();
    let (_, body) = work_at(&app, &token, &id).await;
    assert_eq!(body["work"]["reason"], "request_unreadable", "{body}");
    assert!(runs_of(&app, agent).await.is_empty());

    // The asker cancels what is asked and not started.
    let (status, body) = ask(&app, &token, &format!("{key}-2"), asked("Later", agent)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let second = body["work"]["id"].as_str().unwrap().to_owned();
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/work/{second}/cancel"),
            &token,
            json!({ "reason": "not needed" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled", "{body}");
    tick(&app.state).await.unwrap();
    assert!(runs_of(&app, agent).await.is_empty());
    assert_eq!(hook.count(), 0);
    drain(&app).await;
}

fn with_field(mut value: Value, field: &str, to: Value) -> Value {
    value[field] = to;
    value
}

#[tokio::test]
async fn a_responsibilitys_work_is_listed_shown_and_steered_for_its_owner_of_today() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Handed over", 2).await;
    let id = only_work(&app, &duty).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let bob = operator(&app, &format!("bob-{}@example.test", Uuid::now_v7())).await;
    let carol = operator(&app, &format!("carol-{}@example.test", Uuid::now_v7())).await;
    let bob_token = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let carol_token = token_for(&app.store, app.org_id, carol.id, "carol").await;
    let lists = |token: String| {
        let app = &app;
        let id = id.clone();
        async move {
            let (status, listed) = send(&app.router, auth_get("/api/v1/work", &token)).await;
            assert_eq!(status, StatusCode::OK, "{listed}");
            listed
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == json!(id))
        }
    };
    // Neither of them answers for it.
    assert!(!lists(bob_token.clone()).await);
    assert_eq!(
        work_at(&app, &bob_token, &id).await.0,
        StatusCode::NOT_FOUND
    );

    // The responsibility is handed to Bob. The work was admitted under its former
    // owner; Bob answers for it now, in the list and by id alike.
    sqlx::query("UPDATE responsibilities SET owner_user_id = $2 WHERE id = $1")
        .bind(duty.id)
        .bind(bob.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    assert!(lists(bob_token.clone()).await);
    assert_eq!(work_at(&app, &bob_token, &id).await.0, StatusCode::OK);
    assert!(!lists(carol_token.clone()).await);
    assert_eq!(
        work_at(&app, &carol_token, &id).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, _) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/work/{id}/cancel"),
            &carol_token,
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Bob steers it through the route that needs no responsibility in its path.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/work/{id}/cancel"),
            &bob_token,
            json!({ "reason": "taken over" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled", "{body}");
    drain(&app).await;
}

#[tokio::test]
async fn retiring_or_revoking_stops_work_that_runs_and_pausing_lets_it_finish() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;

    // Paused while its work runs: nothing new starts, and what runs finishes under
    // its frozen version.
    let duty = admitted(&app, "Paused midway", 2).await;
    tick(&app.state).await.unwrap();
    let (status, body) = act(&app, &duty.token, duty.id, "pause").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();
    assert_eq!(only_work(&app, &duty).await["state"], "active");
    assert_eq!(runs_of(&app, duty.agent).await[0].1, "queued");
    let execution = run_to(&app, duty.agent, "succeeded").await;
    assert_eq!(execution, runs_of(&app, duty.agent).await[0].0);
    tick(&app.state).await.unwrap();
    deliver_to(&app, &hook).await;
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "completed", "{body}");

    // Retired while its work runs: the work is cancelled with the reason, and its run
    // with it. A worker that already has the run is given nothing more.
    let duty = admitted(&app, "Retired midway", 2).await;
    tick(&app.state).await.unwrap();
    let execution = runs_of(&app, duty.agent).await[0].0;
    let (token, worker_id) = worker(&app, "retired").await;
    assert_eq!(claim_as(&app, &token, &worker_id).await, Some(execution));
    let (status, body) = act(&app, &duty.token, duty.id, "retire").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let request = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/worker/executions/{execution}/context"))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(&app.router, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("responsibility_retired"),
        "{body}"
    );
    tick(&app.state).await.unwrap();
    let cancel: bool = sqlx::query_scalar("SELECT cancel_requested FROM executions WHERE id = $1")
        .bind(execution)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert!(cancel);
    end_execution(app.store.pool(), execution, "cancelled").await;
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "cancelled", "{body}");
    let reasons: Vec<&str> = body["transitions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|transition| transition["reason"].as_str())
        .collect();
    assert!(reasons.contains(&"responsibility_retired"), "{reasons:?}");
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);

    // Retired after the run was created and before a tick saw it: the worker that
    // claims it is refused, the run fails, and the work ends failed with the reason.
    let duty = admitted(&app, "Retired before the claim", 2).await;
    tick(&app.state).await.unwrap();
    let (status, body) = act(&app, &duty.token, duty.id, "retire").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (token, worker_id) = worker(&app, "late").await;
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            "/api/v1/worker/claim",
            &token,
            Some(json!({ "workerId": worker_id, "harnesses": ["mock"], "target": "local" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(runs_of(&app, duty.agent).await[0].1, "failed");
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "failed", "{body}");
    assert_eq!(body["work"]["reason"], "responsibility_retired", "{body}");
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);

    // A task asked for once whose agent is paused while it runs: the requester may
    // no longer have it work, so the run is stopped the same way.
    let owner = owner_user(&app).await;
    let (status, body) = ask(
        &app,
        &duty.token,
        &format!("midway-{}", Uuid::now_v7()),
        asked("Asked and stopped", duty.agent),
    )
    .await;
    let _ = owner;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["work"]["id"].as_str().unwrap().to_owned();
    tick(&app.state).await.unwrap();
    assert_eq!(runs_of(&app, duty.agent).await.len(), 2);
    sqlx::query("UPDATE agents SET status = 'paused' WHERE id = $1")
        .bind(duty.agent)
        .execute(app.store.pool())
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    assert_eq!(runs_of(&app, duty.agent).await[1].1, "cancelled");
    tick(&app.state).await.unwrap();
    let (_, body) = work_at(&app, &duty.token, &id).await;
    assert_eq!(body["work"]["outcome"], "cancelled", "{body}");
    let reasons: Vec<&str> = body["transitions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|transition| transition["reason"].as_str())
        .collect();
    assert!(reasons.contains(&"actor_inactive"), "{reasons:?}");
    assert_eq!(hook.count(), 1);
    drain(&app).await;
}

/// #739: an item of a team's queue has a record in the ledger, kept by the pass the
/// API makes. The queue's own answers are the same before and after that pass, the
/// record follows a run started and cancelled in the queue, and the ledger's own
/// controls are refused for it: the queue decides, the ledger copies.
#[tokio::test]
async fn work_a_team_queue_runs_is_shown_and_steered_only_in_its_queue() {
    let Some(app) = test_app(true).await else {
        return;
    };
    // The tick is one for all organizations: taken in turn with the other tests
    // that run it, so that it starts none of their work under them.
    let _guard = guard().lock().await;
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let item = queue_item(&app, team, "acme/app#41", 3).await;
    let queue = || async {
        let (status, body) = send(
            &app.router,
            get(&format!("/api/v1/agent-teams/{team}/queue")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    };
    let record = || async {
        let (status, listed) = send(&app.router, get("/api/v1/work?limit=500")).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let found = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|work| work["queueItemId"] == json!(item))
            .cloned()?;
        let (status, detail) = send(
            &app.router,
            get(&format!("/api/v1/work/{}", found["id"].as_str().unwrap())),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        Some(detail)
    };

    // No record before the pass; the queue reads the same after it.
    assert!(record().await.is_none());
    let before = queue().await;
    orbit_api::work_runs::follow_queues(&app.state)
        .await
        .unwrap();
    assert_eq!(queue().await, before);
    let detail = record().await.expect("a record");
    assert_eq!(detail["work"]["state"], "blocked", "{detail}");
    assert_eq!(detail["work"]["sourceRef"]["kind"], "queue", "{detail}");
    assert_eq!(detail["work"]["sourceRef"]["externalKey"], "acme/app#41");
    assert_eq!(states(&detail), ["queued", "blocked"]);
    let id = detail["work"]["id"].as_str().unwrap().to_owned();

    // The ledger's dispatcher starts nothing for it.
    orbit_api::work_runs::tick(&app.state).await.unwrap();
    assert_eq!(record().await.unwrap()["work"]["state"], "blocked");

    // Started in the queue: the record is active and its attempt names the run.
    let (status, started) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/run"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let before = queue().await;
    orbit_api::work_runs::tick(&app.state).await.unwrap();
    assert_eq!(queue().await, before);
    let detail = record().await.unwrap();
    assert_eq!(detail["work"]["state"], "active", "{detail}");
    assert_eq!(detail["work"]["holder"], "team-queue");
    let run = app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .unwrap()
        .team_run_id
        .unwrap();
    assert_eq!(detail["attempts"][0]["teamRunId"], json!(run), "{detail}");

    // Steering it in the ledger is refused, whatever the control; nothing changes.
    for (control, body) in [
        ("cancel", json!({ "reason": "stop" })),
        (
            "reconcile",
            json!({ "found": "nothing", "reason": "looked at the repository" }),
        ),
        ("reopen", json!({})),
    ] {
        let (status, refused) = send(
            &app.router,
            post(&format!("/api/v1/work/{id}/{control}"), body),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{control}: {refused}");
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("run by its team's queue"),
            "{refused}"
        );
    }
    assert_eq!(record().await.unwrap()["work"]["state"], "active");

    // Cancelled in the queue: the record settles as cancelled.
    let (status, cancelled) = send(
        &app.router,
        post(
            &format!("/api/v1/agent-teams/{team}/queue/{item}/cancel"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    let before = queue().await;
    orbit_api::work_runs::tick(&app.state).await.unwrap();
    assert_eq!(queue().await, before);
    let detail = record().await.unwrap();
    assert_eq!(detail["work"]["state"], "settled", "{detail}");
    assert_eq!(detail["work"]["outcome"], "cancelled", "{detail}");
    assert_eq!(detail["attempts"][0]["result"], "stopped", "{detail}");

    // Who sees the record: who may see the item's team. Team isolation is one
    // setting for the whole platform and other tests rely on it, so it is not
    // changed here: both values give the same answers below, and the rule itself
    // is tested without the database (`queue_record_shown`).
    let bob = operator(&app, &format!("queue-bob-{}@example.test", Uuid::now_v7())).await;
    let alice = operator(
        &app,
        &format!("queue-alice-{}@example.test", Uuid::now_v7()),
    )
    .await;
    let his = token_for(&app.store, app.org_id, bob.id, "bob").await;
    let hers = token_for(&app.store, app.org_id, alice.id, "alice").await;
    let sees = |token: String| {
        let (app, id) = (&app, id.clone());
        async move {
            let (status, _) =
                send(&app.router, auth_get(&format!("/api/v1/work/{id}"), &token)).await;
            let (listed, list) =
                send(&app.router, auth_get("/api/v1/work?limit=500", &token)).await;
            assert_eq!(listed, StatusCode::OK, "{list}");
            let in_list = list
                .as_array()
                .unwrap()
                .iter()
                .any(|work| work["id"] == json!(id));
            assert_eq!(
                status == StatusCode::OK,
                in_list,
                "the list and the record agree"
            );
            in_list
        }
    };
    make_private(&app.store, app.org_id, "agent_teams", team, alice.id).await;
    assert!(!sees(his).await);
    assert!(sees(hers).await, "the team's owner sees it");
    assert!(record().await.is_some(), "and an owner of the organization");
}

/// #739: a team is deleted while one of its queue items is held. The item goes with
/// the team; its record stays uncertain, because what the item's run changed outside
/// is still not known. The queue that would have resolved it is gone, so it is said
/// here what was found, once. It cannot be cancelled or tried again: nothing would
/// run it. And who answers for a record follows the team while the team is there.
#[tokio::test]
async fn a_queue_record_whose_team_is_deleted_is_closed_by_saying_what_was_found() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let _guard = guard().lock().await;
    let owner = owner_user(&app).await;
    let owner = token_for(&app.store, app.org_id, owner.id, "queue-owner").await;
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    let item = queue_item(&app, team, "acme/app#77", 3).await;
    let pass = || async {
        orbit_api::work_runs::follow_queues_with(&app.state, true)
            .await
            .unwrap();
    };
    let record = || async {
        let (status, listed) = send(&app.router, get("/api/v1/work?limit=500")).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let found: Vec<Value> = listed
            .as_array()
            .unwrap()
            .iter()
            .filter(|work| work["queueItemId"] == json!(item))
            .cloned()
            .collect();
        assert_eq!(found.len(), 1, "one record for the item: {listed}");
        found[0].clone()
    };
    pass().await;
    let id = record().await["id"].as_str().unwrap().to_owned();

    // The team gets another owner while its item waits: the record's answer follows.
    let carol = operator(
        &app,
        &format!("queue-carol-{}@example.test", Uuid::now_v7()),
    )
    .await;
    make_private(&app.store, app.org_id, "agent_teams", team, carol.id).await;
    pass().await;
    assert_eq!(
        record().await["state"],
        "blocked",
        "still one record, still waiting"
    );
    let hers = token_for(&app.store, app.org_id, carol.id, "carol").await;
    let (status, body) = send(&app.router, auth_get(&format!("/api/v1/work/{id}"), &hers)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the new owner answers for it: {body}"
    );

    // Its run failed after a write nobody confirmed: held in the queue, uncertain here.
    sqlx::query(
        "UPDATE team_queue_items SET status = 'failed', recovery_hold = 'write_unconfirmed', \
         updated_at = now() WHERE id = $1",
    )
    .bind(item)
    .execute(app.store.pool())
    .await
    .unwrap();
    pass().await;
    assert_eq!(record().await["state"], "uncertain");
    let act = |action: &'static str, body: Value| {
        let (app, id) = (&app, id.clone());
        async move {
            send(
                &app.router,
                post(&format!("/api/v1/work/{id}/{action}"), body),
            )
            .await
        }
    };
    let found = json!({"found": "failed", "reason": "the branch was pushed, no pull request"});
    let (status, body) = act("reconcile", found.clone()).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "the queue still decides: {body}"
    );

    // The team is deleted, its queue with it.
    let (status, body) = send(
        &app.router,
        auth_delete(&format!("/api/v1/agent-teams/{team}"), &owner),
    )
    .await;
    assert!(status.is_success(), "{status}: {body}");
    assert!(app
        .store
        .get_team_queue_item(app.org_id, item)
        .await
        .is_err());
    pass().await;
    let left = record().await;
    assert_eq!(
        left["state"], "uncertain",
        "not settled by the deletion: {left}"
    );

    for action in ["cancel", "reopen"] {
        let (status, body) = act(action, json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("is gone"),
            "{body}"
        );
    }
    let (status, body) = act("reconcile", found.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "failed", "{body}");
    let (status, body) = act("reconcile", found).await;
    assert_eq!(status, StatusCode::CONFLICT, "said once: {body}");
    // The pass leaves what was said.
    pass().await;
    let after = record().await;
    assert_eq!(
        (&after["state"], &after["outcome"]),
        (&json!("settled"), &json!("failed"))
    );
}

/// #739: a team run that carries a work contract. It is shut, from its INSERT, to an
/// API replica that would start its steps without the contract; every step this
/// build starts, the first and the ones `advance` starts, is written with the
/// contract and with the requirement that only a narrowing API serves it; and each
/// step's agent is given only what the contract names, whatever its own bindings
/// and the team's are.
#[tokio::test]
async fn every_step_of_a_teams_work_run_carries_the_contract_and_is_narrowed_to_it() {
    use orbit_contracts::responsibility::ResponsibilitySpec;
    use orbit_contracts::work_contract::{ResponsibilityRef, SourceRef, SubjectRef};
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let owner = owner_user(&app).await;
    let named = private_github_connection(&app, owner.id, "Team named").await;
    let unnamed = private_github_connection(&app, owner.id, "Team unnamed").await;
    let first = agent(
        &app,
        owner.id,
        json!([
            { "connector": "github", "connectionId": named,
              "capabilities": ["issues.list", "issues.comment"] },
            { "connector": "github", "connectionId": unnamed, "capabilities": ["issues.list"] },
        ]),
        4,
    )
    .await;
    let second = agent(
        &app,
        owner.id,
        json!([{ "connector": "github", "connectionId": named,
                 "capabilities": ["issues.list", "issues.create"] }]),
        4,
    )
    .await;
    // The team shares the connection the contract does not name with every step.
    // It also names an environment mapping that does not exist: a step that read it
    // would be refused its context, so a context given shows it is not read.
    let team = make_team(
        &app,
        vec![first, second],
        json!({
            "connectionIds": [unnamed], "envMappingIds": [Uuid::now_v7()],
            // The team's own policy is stricter in one way (it always asks) and
            // looser in another (level 3). The step keeps the first.
            "autonomy": { "mode": "fixed", "level": 3, "approvalMode": "always" },
        }),
    )
    .await;
    let team = app.store.get_agent_team(app.org_id, team).await.unwrap();

    // A responsibility whose actor is the team. The run is started here directly,
    // not by the dispatcher, to look at each step.
    let token = token_for(&app.store, app.org_id, owner.id, "team-narrow").await;
    let spec = with(
        with(
            delivered("Team report", first, &[named], owner.id),
            "/actor",
            json!({ "kind": "team", "id": team.id }),
        ),
        "/actions",
        json!([{ "capability": "github.issues.list", "effect": "read", "approvalRequired": false }]),
    );
    let (status, body) = create(&app, &token, spec).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let duty = id_of(&body);
    let stored = body["current"]["spec"].clone();
    let spec: ResponsibilitySpec =
        serde_json::from_value(stored.clone()).unwrap_or_else(|error| panic!("{error}: {body}"));
    let contract = spec
        .occurrence(
            ResponsibilityRef {
                id: duty,
                version: 1,
            },
            SourceRef::Cadence {
                responsibility: duty,
                occurrence: "2026-12-14T06:00:00.000000Z".into(),
            },
            SubjectRef::None {},
            Uuid::now_v7(),
        )
        .unwrap();

    let key = format!("work:{}:1", Uuid::now_v7());
    let start = || async {
        orbit_api::team_runs::start_work_run(
            &app.state,
            &team,
            &contract,
            "Report on the open issues",
            json!({ "workId": Uuid::now_v7() }),
            Some(owner.id),
            &key,
        )
        .await
        .unwrap_or_else(|error| panic!("{}", error.message))
    };
    let run = start().await;
    // Asked again with the same key: the same run, and no second first step.
    assert_eq!(start().await.id, run.id);
    let steps = app.store.list_team_steps(run.id).await.unwrap();
    assert_eq!(steps.len(), 1, "{steps:?}");

    // Shut to a replica from before this change: its turn-taking statement, written
    // out as it was, gets nothing, now and after this build took and gave back turns.
    let earlier_replica = || async {
        sqlx::query_scalar::<_, Uuid>(
            "UPDATE team_runs SET advance_claimed_at = clock_timestamp() \
             WHERE id = $1 AND status = 'running' \
               AND (advance_claimed_at IS NULL \
                    OR advance_claimed_at < now() - make_interval(secs => 30::double precision)) \
             RETURNING id",
        )
        .bind(run.id)
        .fetch_optional(app.store.pool())
        .await
        .unwrap()
    };
    assert_eq!(earlier_replica().await, None);
    // A run without a contract is taken by that statement as before.
    let plain = start_run(&app, make_team(&app, vec![app.agent_id], json!({})).await).await;
    let taken: Option<Uuid> = sqlx::query_scalar(
        "UPDATE team_runs SET advance_claimed_at = clock_timestamp() \
         WHERE id = $1 AND status = 'running' AND advance_claimed_at IS NULL RETURNING id",
    )
    .bind(plain)
    .fetch_optional(app.store.pool())
    .await
    .unwrap();
    assert_eq!(taken, Some(plain));

    // A build from before this change (unreleased; main since #808) credits the
    // first requirement and not the second. It narrows only a run whose contract
    // names its agent, so it must not take this step: with exactly what it credits,
    // the step stays queued. A released API is stopped by the claim trigger instead.
    let mut before = orbit_domain::guarantees::WorkerGuarantees::entries(
        serde_json::from_value(current_guarantees()).ok().as_ref(),
    );
    before.push("control-plane:narrows-work-contract".to_owned());
    let taken = app
        .store
        .claim_next_queued_declared(orbit_store::executions::WorkerClaim {
            org_id: app.org_id,
            worker_id: "replica-before",
            harnesses: &["mock".to_string()],
            target: "local",
            agent_ids: &[first],
            profile_scoped: false,
            team_id: None,
            token_id: None,
            connectors: &[],
            version: None,
            tools: &[],
            guarantees: &before,
            declaration: None,
        })
        .await
        .unwrap();
    assert!(taken.is_none(), "{taken:?}");

    let (worker_token, worker_id) = worker(&app, "team-narrow").await;
    let check_step = |index: usize, agent: Uuid| {
        let (app, worker_token, worker_id) = (&app, worker_token.clone(), worker_id.clone());
        async move {
            let steps = app.store.list_team_steps(run.id).await.unwrap();
            let step = &steps[index];
            assert_eq!(step.agent_id, agent, "step {index}");
            let execution = step.execution_id.expect("an execution");
            let (input, tools): (Value, Vec<String>) =
                sqlx::query_as("SELECT input, required_guarantees FROM executions WHERE id = $1")
                    .bind(execution)
                    .fetch_one(app.store.pool())
                    .await
                    .unwrap();
            assert_eq!(
                tools,
                [
                    "control-plane:narrows-work-contract",
                    "control-plane:narrows-team-work"
                ],
                "step {index}"
            );
            // Of what the team shares, the step is written with nothing the
            // contract does not name.
            assert_eq!(input["team"]["connectionIds"], json!([]), "step {index}");
            assert_eq!(input["team"]["envMappingIds"], json!([]), "step {index}");
            assert_eq!(
                input["workContract"]["authority"]["actor"]["id"],
                json!(run.team_id)
            );
            assert_eq!(
                input[orbit_domain::TEAM_AUTONOMY_KEY],
                json!({ "mode": "fixed", "level": 2, "approvalMode": "always" }),
                "step {index}"
            );
            // The worker that takes it is given one binding with one capability.
            let (status, claimed) = send(
                &app.router,
                worker_request(
                    "POST",
                    "/api/v1/worker/claim",
                    &worker_token,
                    Some(json!({
                        "workerId": worker_id, "harnesses": ["mock"], "target": "local",
                        "agentIds": [agent],
                        "connectors": ["github"], "guarantees": current_guarantees(),
                    })),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{claimed}");
            assert_eq!(
                claimed["execution"]["execution"]["id"],
                json!(execution),
                "step {index}: {claimed}"
            );
            let (status, context) = send(
                &app.router,
                worker_request(
                    "GET",
                    &format!("/api/v1/worker/executions/{execution}/context"),
                    &worker_token,
                    None,
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{context}");
            assert_eq!(
                context["spec"]["connectors"],
                json!([{ "connector": "github", "connectionId": named,
                         "capabilities": ["issues.list"] }]),
                "step {index}: {context}"
            );
            // No completion policy applies to it: it is given no check plan and
            // no delivery attempt, and a check receipt sent for it is refused.
            assert_eq!(context["checkPlan"], Value::Null, "step {index}");
            assert_eq!(context["boundCheckPlan"], Value::Null, "step {index}");
            assert_eq!(context["deliveryAttempt"], Value::Null, "step {index}");
            let now = Utc::now();
            let (status, body) = send(
                &app.router,
                worker_request(
                    "POST",
                    &format!("/api/v1/worker/executions/{execution}/checks"),
                    &worker_token,
                    Some(json!({
                        "check": "node-test-v1", "phase": "final",
                        "dispatchedAt": context["execution"]["startedAt"],
                        "startedAt": now, "finishedAt": now,
                        "commit": "a".repeat(40), "tree": "b".repeat(40),
                        "exitCode": 0, "result": "passed",
                    })),
                ),
            )
            .await;
            assert!(status.is_client_error(), "step {index}: {status} {body}");
            for (connection, expected) in
                [(named, StatusCode::OK), (unnamed, StatusCode::FORBIDDEN)]
            {
                let (status, body) = send(
                    &app.router,
                    worker_request(
                        "GET",
                        &format!("/api/v1/worker/connections/{connection}?executionId={execution}"),
                        &worker_token,
                        None,
                    ),
                )
                .await;
                assert_eq!(
                    status, expected,
                    "step {index}, {connection}: {}",
                    body["error"]
                );
            }
            execution
        }
    };
    let execution = check_step(0, first).await;

    // The first step ends; this build takes its turn and starts the second step.
    app.store
        .mark_execution_running(execution, None)
        .await
        .unwrap();
    app.store
        .finish_execution(
            execution,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({ "summary": "listed" })),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let current = app.store.get_team_run(app.org_id, run.id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, current)
        .await
        .unwrap();
    assert_eq!(app.store.list_team_steps(run.id).await.unwrap().len(), 2);
    assert_eq!(earlier_replica().await, None, "still shut after a turn");
    let turn: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT work_advance_claimed_at FROM team_runs WHERE id = $1")
            .bind(run.id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert!(turn.is_none(), "the turn was given back");
    let last = check_step(1, second).await;

    // One replica of this release has the turn at a time, a turn given back can be
    // taken again, and the first column stays as the run was written with it.
    let (_, token) = app
        .store
        .claim_team_run_advance(run.id, 30)
        .await
        .unwrap()
        .expect("the turn");
    assert!(app
        .store
        .claim_team_run_advance(run.id, 30)
        .await
        .unwrap()
        .is_none());
    assert_eq!(earlier_replica().await, None, "shut while a turn is held");
    let other = token + chrono::Duration::seconds(1);
    assert!(!app
        .store
        .release_team_run_advance(run.id, other)
        .await
        .unwrap());
    assert!(app
        .store
        .release_team_run_advance(run.id, token)
        .await
        .unwrap());
    let (again, held) = app
        .store
        .claim_team_run_advance(run.id, 30)
        .await
        .unwrap()
        .expect("the turn again");
    assert!(
        again
            .advance_claimed_at
            .is_some_and(|until| until > Utc::now() + chrono::Duration::days(365 * 90)),
        "{:?}",
        again.advance_claimed_at
    );
    assert!(app
        .store
        .release_team_run_advance(run.id, held)
        .await
        .unwrap());

    // The last step ends and the run ends with it: succeeded, its turn given back,
    // still shut to an earlier release, and its team's output is given the run.
    app.store.mark_execution_running(last, None).await.unwrap();
    app.store
        .finish_execution(
            last,
            orbit_domain::ExecutionStatus::Succeeded,
            Some(&json!({ "summary": "reported" })),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let current = app.store.get_team_run(app.org_id, run.id).await.unwrap();
    orbit_api::team_runs::advance(&app.state, current)
        .await
        .unwrap();
    let ended = app.store.get_team_run(app.org_id, run.id).await.unwrap();
    assert_eq!(ended.status, "succeeded", "{:?}", ended.error);
    assert_eq!(app.store.list_team_steps(run.id).await.unwrap().len(), 2);
    let turn: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT work_advance_claimed_at FROM team_runs WHERE id = $1")
            .bind(run.id)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert!(turn.is_none(), "the turn was given back at the end");
    assert_eq!(earlier_replica().await, None, "an ended run stays shut");
    drain(&app).await;
}

/// #739: what does not become a team's work run. The key of a work run is the
/// platform's, a run that already holds it is never handed back as the work's, and a
/// contract is run only by the team it names, in a mode whose every step is an
/// execution the control plane narrows.
#[tokio::test]
async fn a_teams_work_run_is_started_only_for_its_own_team_and_key() {
    use orbit_contracts::responsibility::ResponsibilitySpec;
    use orbit_contracts::work_contract::{ResponsibilityRef, SourceRef, SubjectRef};
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "team-refusals").await;
    let member = agent(&app, owner.id, json!([]), 4).await;
    let team = make_team(&app, vec![member, member], json!({})).await;
    let other = make_team(&app, vec![member], json!({})).await;
    let native = make_team(&app, vec![member], json!({ "mode": "native" })).await;
    let contract_for = |team: Uuid| {
        let (app, token) = (&app, token.clone());
        async move {
            let spec = with(
                delivered(&format!("Team refusals {team}"), member, &[], owner.id),
                "/actor",
                json!({ "kind": "team", "id": team }),
            );
            let (status, body) = create(app, &token, spec).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let duty = id_of(&body);
            let spec: ResponsibilitySpec =
                serde_json::from_value(body["current"]["spec"].clone()).unwrap();
            spec.occurrence(
                ResponsibilityRef {
                    id: duty,
                    version: 1,
                },
                SourceRef::Cadence {
                    responsibility: duty,
                    occurrence: "2026-12-14T06:00:00.000000Z".into(),
                },
                SubjectRef::None {},
                Uuid::now_v7(),
            )
            .unwrap()
        }
    };
    let start =
        |team: Uuid, contract: orbit_contracts::work_contract::WorkContract, key: String| {
            let app = &app;
            async move {
                let team = app.store.get_agent_team(app.org_id, team).await.unwrap();
                orbit_api::team_runs::start_work_run(
                    &app.state,
                    &team,
                    &contract,
                    "Report",
                    json!({}),
                    Some(owner.id),
                    &key,
                )
                .await
                .map(|run| run.id)
                .map_err(|error| error.message)
            }
        };
    let runs_of_team = |team: Uuid| {
        let app = &app;
        async move {
            sqlx::query_as::<_, (Uuid, String, Option<String>)>(
                "SELECT id, status, error FROM team_runs WHERE team_id = $1 ORDER BY created_at",
            )
            .bind(team)
            .fetch_all(app.store.pool())
            .await
            .unwrap()
        }
    };
    let end = |run: Uuid| {
        let app = &app;
        async move {
            sqlx::query(
                "UPDATE team_runs SET status = 'failed', finished_at = now() WHERE id = $1",
            )
            .bind(run)
            .execute(app.store.pool())
            .await
            .unwrap();
        }
    };

    // A key of that form is not a caller's to give.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{team}/runs"),
            &token,
            json!({ "task": "go", "idempotencyKey": "Work:mine" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(runs_of_team(team).await.is_empty());

    // A run that holds the key without being this work's run is not returned for it.
    let contract = contract_for(team).await;
    let key = format!("work:{}:1", Uuid::now_v7());
    let squatter = app
        .store
        .create_team_run_with_key(app.org_id, team, &json!({ "task": "x" }), None, Some(&key))
        .await
        .unwrap();
    let refused = start(team, contract.clone(), key).await.unwrap_err();
    assert!(refused.contains("another run already holds"), "{refused}");
    assert_eq!(runs_of_team(team).await.len(), 1);
    end(squatter.id).await;

    // The contract names one team. Another team does not run it, and no run is
    // made for the refusal.
    let refused = start(
        other,
        contract.clone(),
        format!("work:{}:1", Uuid::now_v7()),
    )
    .await
    .unwrap_err();
    assert!(
        refused.contains("another organization or actor"),
        "{refused}"
    );
    assert!(runs_of_team(other).await.is_empty());

    // A native team's members run inside one harness, where nothing narrows them.
    let refused = start(
        native,
        contract_for(native).await,
        format!("work:{}:1", Uuid::now_v7()),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("native"), "{refused}");
    assert!(runs_of_team(native).await.is_empty());

    // A run in progress that was not started as a work run, and so is open to
    // earlier replicas, is given a contract: it starts no further step.
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("/api/v1/agent-teams/{team}/runs"),
            &token,
            json!({ "task": "go" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let midway: Uuid = body["run"]["id"].as_str().unwrap().parse().unwrap();
    sqlx::query(
        "UPDATE team_runs SET input = jsonb_set(input, '{workContract}', $2) WHERE id = $1",
    )
    .bind(midway)
    .bind(json!(contract))
    .execute(app.store.pool())
    .await
    .unwrap();
    succeed_current_step(&app, midway).await;
    let stored = app.store.get_team_run(app.org_id, midway).await.unwrap();
    let _ = orbit_api::team_runs::advance(&app.state, stored).await;
    let runs = runs_of_team(team).await;
    let (_, status, error) = runs.iter().find(|run| run.0 == midway).unwrap();
    assert_eq!(status, "failed");
    assert!(
        error.as_deref().unwrap_or_default().contains("not shut"),
        "{error:?}"
    );
    assert_eq!(app.store.list_team_steps(midway).await.unwrap().len(), 1);
    drain(&app).await;
}

struct TeamDuty {
    token: String,
    id: Uuid,
    team: Uuid,
    agents: [Uuid; 2],
}

/// A responsibility for a delivered report whose actor is a team of two steps,
/// with one occurrence admitted as work.
async fn team_admitted(app: &TestApp, name: &str, attempts: u8) -> TeamDuty {
    team_admitted_with(app, name, attempts, |_| json!({})).await
}

/// [`team_admitted`], with more of the team's definition, given its first agent.
async fn team_admitted_with(
    app: &TestApp,
    name: &str,
    attempts: u8,
    extra: impl Fn(Uuid) -> Value,
) -> TeamDuty {
    let owner = owner_user(app).await;
    let token = token_for(&app.store, app.org_id, owner.id, name).await;
    let first = agent(app, owner.id, json!([]), 2).await;
    let second = agent(app, owner.id, json!([]), 2).await;
    let team = make_team(app, vec![first, second], extra(first)).await;
    let spec = with(
        with(
            delivered(name, first, &[], owner.id),
            "/actor",
            json!({ "kind": "team", "id": team }),
        ),
        "/budgets/attemptsPerOccurrence",
        json!(attempts),
    );
    let (status, body) = create(app, &token, spec).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["runsWork"], true, "{body}");
    let id = id_of(&body);
    assert_eq!(occurrence(app, id).await, "work_admitted");
    TeamDuty {
        token,
        id,
        team,
        agents: [first, second],
    }
}

impl TeamDuty {
    fn duty(&self) -> Duty {
        Duty {
            token: self.token.clone(),
            id: self.id,
            agent: self.agents[0],
        }
    }
}

/// The runs of one team, oldest first: id, status, key, error.
async fn team_runs_of(
    app: &TestApp,
    team: Uuid,
) -> Vec<(Uuid, String, Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT id, status, idempotency_key, error FROM team_runs \
         WHERE team_id = $1 ORDER BY created_at, id",
    )
    .bind(team)
    .fetch_all(app.store.pool())
    .await
    .unwrap()
}

/// Take the team run's turn, as the team loop of this release does.
async fn turn(app: &TestApp, run: Uuid) {
    let current = app.store.get_team_run(app.org_id, run).await.unwrap();
    orbit_api::team_runs::advance(&app.state, current)
        .await
        .unwrap();
}

/// #739: work whose actor is a team is run by the team, one step after the other,
/// each held to the contract, and is completed only when the team's own output was
/// delivered.
#[tokio::test]
async fn a_teams_report_runs_through_its_steps_and_completes_when_its_output_was_delivered() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let team = team_admitted(&app, "Team daily", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    let item = only_work(&app, &duty).await;
    assert_eq!(item["state"], "queued", "{item}");
    let work_id = item["id"].as_str().unwrap().to_string();

    // The dispatcher starts the team's run, under the key of the work's first run.
    tick(&app.state).await.unwrap();
    assert_eq!(only_work(&app, &duty).await["state"], "active");
    let runs = team_runs_of(&app, team.team).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].1, "running");
    assert_eq!(
        runs[0].2.as_deref(),
        Some(format!("work:{work_id}:1").as_str())
    );
    let run = runs[0].0;
    let attempt: (Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT execution_id, team_run_id FROM work_attempts \
         WHERE work_id = $1::uuid AND result IS NULL",
    )
    .bind(&work_id)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    assert_eq!(attempt, (None, Some(run)));
    let steps = app.store.list_team_steps(run).await.unwrap();
    assert_eq!(steps.len(), 1);
    let input: Value = sqlx::query_scalar("SELECT input FROM executions WHERE id = $1")
        .bind(steps[0].execution_id.unwrap())
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert_eq!(input["workContract"]["goal"]["kind"], "report", "{input}");
    assert_eq!(
        input["teamAutonomy"],
        json!({ "mode": "fixed", "level": 2 }),
        "{input}"
    );

    // More ticks while it runs start nothing else and settle nothing.
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    assert_eq!(team_runs_of(&app, team.team).await.len(), 1);
    assert_eq!(only_work(&app, &duty).await["state"], "active");

    // A worker runs each step; the team's turn starts the next and ends the run.
    run_to(&app, team.agents[0], "succeeded").await;
    turn(&app, run).await;
    tick(&app.state).await.unwrap();
    assert_eq!(only_work(&app, &duty).await["state"], "active");
    run_to(&app, team.agents[1], "succeeded").await;
    turn(&app, run).await;
    assert_eq!(team_runs_of(&app, team.team).await[0].1, "succeeded");

    // Its work decides whether it was delivered: the run claims nothing of its own (#997).
    reconcile_own_outcomes(&app).await.unwrap();
    let ended = app.store.get_team_run(app.org_id, run).await.unwrap();
    assert_eq!(ended.delivery, None);
    let verified: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM github_delivery_verifications WHERE team_run_id = $1",
    )
    .bind(run)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    assert_eq!(verified, 0);

    // The run's success alone completes nothing: the evidence is the delivery.
    tick(&app.state).await.unwrap();
    assert_eq!(only_work(&app, &duty).await["state"], "active");
    assert_eq!(hook.count(), 0);
    deliver_to(&app, &hook).await;
    assert_eq!(hook.count(), 1);
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "completed");
    assert_eq!(body["work"]["attempts"], 1);
    assert_eq!(body["attempts"][0]["result"], "succeeded", "{body}");
    // The decision is bound to the team's run and rests on the team's delivery.
    let decision = &body["decisions"][0]["decision"];
    assert_eq!(
        decision["bound"]["run"],
        json!({ "kind": "team_run", "id": run }),
        "{body}"
    );
    assert_eq!(decision["authority"]["actor"]["id"], json!(team.team));
    assert_eq!(decision["requirements"][0]["state"], "satisfied");

    // Settled work is not run again.
    tick(&app.state).await.unwrap();
    assert_eq!(team_runs_of(&app, team.team).await.len(), 1);
    assert_eq!(hook.count(), 1);
    drain(&app).await;
}

/// #739: what stops a team's work, and what does not start it.
#[tokio::test]
async fn a_teams_work_is_refused_stopped_timed_and_found_again() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let id_of_work = |item: &Value| -> Uuid { item["id"].as_str().unwrap().parse().unwrap() };

    // No output of the team: refused before anything runs. An output of every
    // agent's runs is not the team's.
    make_output(&app, &hook, "webhook").await;
    let team = team_admitted(&app, "Team nowhere", 2).await;
    tick(&app.state).await.unwrap();
    let body = detail(&app, &team.duty()).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "failed");
    assert!(
        body["work"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("no enabled output delivers this team's successful runs"),
        "{body}"
    );
    assert!(team_runs_of(&app, team.team).await.is_empty());

    // Cancelling the work cancels the team's run and its step; the cancelled run
    // settles the work.
    let team = team_admitted(&app, "Team stop the work", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    tick(&app.state).await.unwrap();
    let run = team_runs_of(&app, team.team).await[0].0;
    let step = app.store.list_team_steps(run).await.unwrap()[0]
        .execution_id
        .unwrap();
    app.store
        .cancel_work(
            app.org_id,
            id_of_work(&only_work(&app, &duty).await),
            Some("not needed"),
            Some("test"),
        )
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    let runs = team_runs_of(&app, team.team).await;
    assert_eq!(runs[0].1, "cancelled", "{runs:?}");
    assert_eq!(runs[0].3.as_deref(), Some("its work was cancelled"));
    let status: String = sqlx::query_scalar("SELECT status FROM executions WHERE id = $1")
        .bind(step)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert_eq!(status, "cancelled");
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled");

    // Cancelling the team's run itself cancels the work instead of queueing it again.
    let team = team_admitted(&app, "Team stop the run", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    tick(&app.state).await.unwrap();
    let run = team_runs_of(&app, team.team).await[0].0;
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled");
    tick(&app.state).await.unwrap();
    assert_eq!(team_runs_of(&app, team.team).await.len(), 1);

    // A team's run has no time limit of its own: the dispatcher keeps the attempt's.
    // A run older than the budget is cancelled and the attempt failed; the work is
    // tried again with a run of its own.
    let team = team_admitted(&app, "Team too slow", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    tick(&app.state).await.unwrap();
    let run = team_runs_of(&app, team.team).await[0].0;
    let minutes: i64 = sqlx::query_scalar(
        "SELECT (input->'payload'->>'minutesPerAttempt')::bigint FROM team_runs WHERE id = $1",
    )
    .bind(run)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE team_runs SET created_at = now() - make_interval(mins => $2::int + 1) WHERE id = $1",
    )
    .bind(run)
    .bind(minutes as i32)
    .execute(app.store.pool())
    .await
    .unwrap();
    tick(&app.state).await.unwrap();
    let runs = team_runs_of(&app, team.team).await;
    assert_eq!(runs[0].1, "cancelled", "{runs:?}");
    assert_eq!(runs[0].3.as_deref(), Some("its work ran out of time"));
    let body = detail(&app, &duty).await;
    assert_eq!(body["attempts"][0]["result"], "failed", "{body}");
    assert!(
        body["attempts"][0]["error"]
            .as_str()
            .unwrap()
            .starts_with("the team's run took longer than"),
        "{body}"
    );
    assert_ne!(body["work"]["state"], "settled", "{body}");
    let work_id = id_of_work(&body["work"]);
    sqlx::query("UPDATE work_items SET next_at = now() WHERE id = $1")
        .bind(work_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    let runs = team_runs_of(&app, team.team).await;
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(
        runs[1].2.as_deref(),
        Some(format!("work:{work_id}:2").as_str())
    );
    assert_eq!(runs[1].1, "running");
    app.store
        .cancel_work(app.org_id, work_id, Some("done here"), Some("test"))
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();

    // One run of a team at a time, as for its scheduled runs: while the team runs
    // something else its work waits, and starts when that run is over.
    let team = team_admitted(&app, "Team busy", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    let other = start_run(&app, team.team).await;
    tick(&app.state).await.unwrap();
    let item = only_work(&app, &duty).await;
    assert_eq!(item["state"], "waiting", "{item}");
    assert_eq!(item["reason"], "the team is running another run", "{item}");
    assert_eq!(team_runs_of(&app, team.team).await.len(), 1);
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{other}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let work_id = id_of_work(&item);
    sqlx::query("UPDATE work_items SET next_at = now() WHERE id = $1")
        .bind(work_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    let runs = team_runs_of(&app, team.team).await;
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[1].1, "running");
    app.store
        .cancel_work(app.org_id, work_id, Some("done here"), Some("test"))
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();

    // A dispatcher that stopped after writing the run and before its first step:
    // the run is shut to everything but its turn, so the next dispatcher finds it
    // by its key and starts the step.
    let team = team_admitted(&app, "Team found again", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    let work_id = id_of_work(&only_work(&app, &duty).await);
    tick(&app.state).await.unwrap();
    let run = team_runs_of(&app, team.team).await[0].0;
    // Put it back as that dispatcher left it: no step, no execution, the claim lost.
    sqlx::query("DELETE FROM team_steps WHERE run_id = $1")
        .bind(run)
        .execute(app.store.pool())
        .await
        .unwrap();
    sqlx::query("DELETE FROM executions WHERE team_run_id = $1")
        .bind(run)
        .execute(app.store.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE work_attempts SET started_at = NULL, team_run_id = NULL \
         WHERE work_id = $1 AND result IS NULL",
    )
    .bind(work_id)
    .execute(app.store.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE work_items SET lease_until = now() - interval '1 second' WHERE id = $1")
        .bind(work_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    let runs = team_runs_of(&app, team.team).await;
    assert_eq!(runs.len(), 1, "the same run, not a second: {runs:?}");
    assert_eq!(runs[0].0, run);
    assert_eq!(app.store.list_team_steps(run).await.unwrap().len(), 1);
    assert_eq!(only_work(&app, &duty).await["state"], "active");

    // Release 0.41.1 can copy a run's input, contract included, into a new run and
    // start its steps as ordinary steps. Neither statement is accepted: the run is
    // not written unless it is shut, and no step of a run that carries a contract
    // is written without the contract.
    let input: Value = sqlx::query_scalar("SELECT input FROM team_runs WHERE id = $1")
        .bind(run)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    let copied = sqlx::query(
        "INSERT INTO team_runs (id, org_id, team_id, status, input, requested_by, idempotency_key) \
         VALUES ($1, $2, $3, 'running', $4, NULL, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(app.org_id)
    .bind(team.team)
    .bind(&input)
    .execute(app.store.pool())
    .await;
    assert!(
        copied
            .as_ref()
            .is_err_and(|error| error.to_string().contains("written shut")),
        "{copied:?}"
    );
    let step: Uuid = sqlx::query_scalar("SELECT id FROM executions WHERE team_run_id = $1")
        .bind(run)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    let bare = sqlx::query(
        "INSERT INTO executions (id, org_id, agent_id, agent_version_id, agent_name, \
             harness_kind, trigger_source, placement, input, timeout_seconds, team_run_id, \
             team_step_index, status) \
         SELECT $2, org_id, agent_id, agent_version_id, agent_name, harness_kind, \
             trigger_source, placement, input - 'workContract', timeout_seconds, team_run_id, \
             7, 'queued' FROM executions WHERE id = $1",
    )
    .bind(step)
    .bind(Uuid::now_v7())
    .execute(app.store.pool())
    .await;
    assert!(
        bare.as_ref()
            .is_err_and(|error| error.to_string().contains("carries the contract")),
        "{bare:?}"
    );
    app.store
        .cancel_work(app.org_id, work_id, Some("done here"), Some("test"))
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    assert_eq!(hook.count(), 0);
    drain(&app).await;
}

/// #739: a team's work that cannot start yet costs nothing and leaves no run
/// behind, and a run nothing follows any more is ended.
#[tokio::test]
async fn a_teams_work_that_cannot_start_leaves_no_run_and_a_run_without_work_is_ended() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let id_of_work = |item: &Value| -> Uuid { item["id"].as_str().unwrap().parse().unwrap() };
    let again = |work: Uuid| {
        let app = &app;
        async move {
            sqlx::query("UPDATE work_items SET next_at = now() WHERE id = $1")
                .bind(work)
                .execute(app.store.pool())
                .await
                .unwrap();
            tick(&app.state).await.unwrap();
        }
    };

    // The first step's agent is at its hourly limit: the work waits. No attempt is
    // spent and no run is left holding the key, however often it is tried.
    let team = team_admitted(&app, "Team delayed", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    let limit = |to: Value| {
        let (app, agent) = (&app, team.agents[0]);
        async move {
            sqlx::query(
                "UPDATE agent_versions SET spec = jsonb_set(spec, '{autonomy,maxExecutionsPerHour}', $2) \
                 WHERE agent_id = $1",
            )
            .bind(agent)
            .bind(to)
            .execute(app.store.pool())
            .await
            .unwrap();
        }
    };
    limit(json!(0)).await;
    tick(&app.state).await.unwrap();
    let item = only_work(&app, &duty).await;
    let work_id = id_of_work(&item);
    again(work_id).await;
    again(work_id).await;
    let item = only_work(&app, &duty).await;
    assert_eq!(item["state"], "waiting", "{item}");
    assert_eq!(item["attempts"], 0, "{item}");
    assert!(
        item["reason"].as_str().unwrap().contains("quota reached"),
        "{item}"
    );
    let runs = team_runs_of(&app, team.team).await;
    assert!(runs.is_empty(), "{runs:?}");
    assert!(!app
        .store
        .has_running_team_run(app.org_id, team.team)
        .await
        .unwrap());
    // The limit is lifted: the work starts, with the key of its first run.
    limit(Value::Null).await;
    again(work_id).await;
    let runs = team_runs_of(&app, team.team).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(
        runs[0].2.as_deref(),
        Some(format!("work:{work_id}:1").as_str())
    );
    assert_eq!(only_work(&app, &duty).await["attempts"], 1);

    // Retiring the responsibility while the team runs cancels the work and the run.
    let (status, body) = act(&app, &duty.token, duty.id, "retire").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();
    let runs = team_runs_of(&app, team.team).await;
    assert_eq!(runs[0].1, "cancelled", "{runs:?}");
    assert_eq!(runs[0].3.as_deref(), Some("its work may not go on"));
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled");

    // A native team and a team with a workflow are refused before a run is written.
    for (name, extra, why) in [
        ("Team native", json!({ "mode": "native" }), "a native team"),
        (
            "Team workflow",
            json!({ "mode": "workflow" }),
            "a team with a workflow",
        ),
    ] {
        let team = team_admitted_with(&app, name, 2, |first| {
            let mut extra = extra.clone();
            if extra["mode"] == "workflow" {
                extra["workflow"] = json!({
                    "nodes": [{ "id": "only", "name": "Only", "agentId": first, "outcomes": [] }],
                    "edges": [{ "id": "start-only", "from": "start", "to": "only",
                                "when": "always", "outcome": null }],
                });
            }
            extra
        })
        .await;
        super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
        tick(&app.state).await.unwrap();
        let body = detail(&app, &team.duty()).await;
        assert_eq!(body["work"]["state"], "settled", "{name}: {body}");
        assert_eq!(body["work"]["outcome"], "failed", "{name}: {body}");
        assert!(
            body["work"]["reason"].as_str().unwrap().contains(why),
            "{name}: {body}"
        );
        assert!(team_runs_of(&app, team.team).await.is_empty(), "{name}");
    }

    // A run written by a dispatcher that stopped before its first step, whose work
    // was cancelled before anyone found the run again: nothing follows it, so it
    // is ended, and the team is not held busy by it.
    let team = team_admitted(&app, "Team left behind", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    tick(&app.state).await.unwrap();
    let item = only_work(&app, &duty).await;
    let work_id = id_of_work(&item);
    let run = team_runs_of(&app, team.team).await[0].0;
    sqlx::query("DELETE FROM team_steps WHERE run_id = $1")
        .bind(run)
        .execute(app.store.pool())
        .await
        .unwrap();
    sqlx::query("DELETE FROM executions WHERE team_run_id = $1")
        .bind(run)
        .execute(app.store.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE work_attempts SET started_at = NULL, team_run_id = NULL \
         WHERE work_id = $1 AND result IS NULL",
    )
    .bind(work_id)
    .execute(app.store.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE work_items SET lease_until = now() - interval '1 second' WHERE id = $1")
        .bind(work_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &work_id.to_string(),
        "cancel",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "settled", "{body}");
    assert_eq!(body["work"]["outcome"], "cancelled");
    let runs = team_runs_of(&app, team.team).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].1, "cancelled", "{runs:?}");
    assert_eq!(runs[0].3.as_deref(), Some("its work is settled"));
    assert!(!app
        .store
        .has_running_team_run(app.org_id, team.team)
        .await
        .unwrap());

    // The dispatcher that cancelled a run for its time and stopped before ending
    // the attempt: the next one ends the attempt as failed and the work is tried
    // again, instead of taking the cancelled run for a cancelled piece of work.
    let team = team_admitted(&app, "Team out of time", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    tick(&app.state).await.unwrap();
    let run = team_runs_of(&app, team.team).await[0].0;
    let current = app.store.get_team_run(app.org_id, run).await.unwrap();
    let cancelled = app
        .store
        .request_team_run_cancel(app.org_id, run)
        .await
        .unwrap();
    assert_eq!(cancelled.len(), 1);
    app.store
        .finish_team_run(
            current.id,
            "cancelled",
            None,
            Some("its work ran out of time"),
        )
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["attempts"][0]["result"], "failed", "{body}");
    assert_eq!(body["attempts"][0]["teamRunId"], json!(run), "{body}");
    assert_ne!(body["work"]["state"], "settled", "{body}");
    assert_ne!(body["work"]["outcome"], "cancelled", "{body}");
    let work_id = id_of_work(&body["work"]);
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &work_id.to_string(),
        "cancel",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Work whose dispatcher lost its lease after the team's run started is
    // uncertain. Nothing can be said about it while that run goes on: saying it
    // changed nothing would start a second run beside the first.
    let team = team_admitted(&app, "Team uncertain", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    tick(&app.state).await.unwrap();
    let work_id = id_of_work(&only_work(&app, &duty).await);
    let run = team_runs_of(&app, team.team).await[0].0;
    sqlx::query("UPDATE work_items SET lease_until = now() - interval '1 second' WHERE id = $1")
        .bind(work_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    app.store.recover_work(Some(app.org_id)).await.unwrap();
    assert_eq!(only_work(&app, &duty).await["state"], "uncertain");
    let found = json!({ "found": "nothing", "reason": "looked at the receiver" });
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &work_id.to_string(),
        "reconcile",
        found.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&format!("team run {run} is running")),
        "{body}"
    );
    let (status, body) = send(
        &app.router,
        post(&format!("/api/v1/team-runs/{run}/cancel"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &work_id.to_string(),
        "reconcile",
        found,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &work_id.to_string(),
        "cancel",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();

    // Asked for once, with a team as the actor: taken, and run by the team.
    let team = team_admitted(&app, "Team asked", 2).await;
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    let duty = team.duty();
    let first = id_of_work(&only_work(&app, &duty).await);
    let (status, body) = control(
        &app,
        &duty.token,
        &duty,
        &first.to_string(),
        "cancel",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let before = team_runs_of(&app, team.team).await.len();
    assert_eq!(before, 0);
    let (status, body) = ask(
        &app,
        &team.token,
        &format!("team-asked-{}", Uuid::now_v7()),
        with_field(
            asked("Team asked once", team.agents[0]),
            "actor",
            json!({ "kind": "team", "id": team.team }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let asked_id = body["work"]["id"].as_str().unwrap().to_owned();
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    let (status, body) = work_at(&app, &team.token, &asked_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let runs = team_runs_of(&app, team.team).await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(body["work"]["state"], "active", "{body}");
    assert_eq!(body["attempts"][0]["teamRunId"], json!(runs[0].0), "{body}");
    assert_eq!(
        runs[0].2.as_deref(),
        Some(format!("work:{asked_id}:1").as_str())
    );
    for run in runs {
        let _ = send(
            &app.router,
            post(&format!("/api/v1/team-runs/{}/cancel", run.0), json!({})),
        )
        .await;
    }
    for _ in 0..4 {
        tick(&app.state).await.unwrap();
    }
    assert_eq!(hook.count(), 0);
    drain(&app).await;
}

/// #739: a team's work is seen and steered by who answers for its responsibility
/// and by nobody else, and the run goes on with the team it started with when the
/// team is edited while it runs.
#[tokio::test]
async fn a_teams_work_is_steered_only_by_who_may_and_keeps_the_team_it_started_with() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let team = team_admitted(&app, "Team of its owner", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    tick(&app.state).await.unwrap();
    let id = only_work(&app, &duty).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let run = team_runs_of(&app, team.team).await[0].0;

    // Not a caller who can only read, and not another user: the second is not told
    // that the work exists, in the list, by its address or through a control.
    let owner = owner_user(&app).await;
    let reader =
        token_with_scopes(&app.store, app.org_id, owner.id, "reader", &["agents:read"]).await;
    let other = operator(&app, &format!("other-{}@example.test", Uuid::now_v7())).await;
    let other_token = token_for(&app.store, app.org_id, other.id, "other").await;
    for action in ["cancel", "reopen"] {
        let (status, body) = control(&app, &reader, &duty, &id, action, json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{action}: {body}");
        let (status, body) = control(&app, &other_token, &duty, &id, action, json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action}: {body}");
    }
    let (status, body) = control(
        &app,
        &other_token,
        &duty,
        &id,
        "reconcile",
        json!({ "found": "nothing", "reason": "I say so" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = work_at(&app, &other_token, &id).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = send(
        &app.router,
        auth_get(
            &format!("/api/v1/responsibilities/{}/work/{id}", duty.id),
            &other_token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, listed) = send(&app.router, auth_get("/api/v1/work", &other_token)).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(
        !listed
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == json!(id)),
        "{listed}"
    );
    // Its owner sees it, with the team's run of its attempt.
    let (status, body) = work_at(&app, &duty.token, &id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["attempts"][0]["teamRunId"], json!(run), "{body}");
    assert_eq!(only_work(&app, &duty).await["state"], "active");
    assert_eq!(team_runs_of(&app, team.team).await[0].1, "running");

    // The team is edited while its work runs: its second step is given to another
    // agent. The run was written with the team as it was, and goes on with that.
    let third = agent(&app, owner.id, json!([]), 2).await;
    let changed = sqlx::query(
        "UPDATE agent_teams SET definition = jsonb_set(definition, '{steps}', $2) WHERE id = $1",
    )
    .bind(team.team)
    .bind(json!([{ "agentId": team.agents[0] }, { "agentId": third }]))
    .execute(app.store.pool())
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    run_to(&app, team.agents[0], "succeeded").await;
    turn(&app, run).await;
    let steps = app.store.list_team_steps(run).await.unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[1].agent_id, team.agents[1]);
    assert!(runs_of(&app, third).await.is_empty());
    run_to(&app, team.agents[1], "succeeded").await;
    turn(&app, run).await;
    deliver_to(&app, &hook).await;
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "completed", "{body}");
    assert_eq!(hook.count(), 1);
    drain(&app).await;
}

/// The decision kept for a piece of work's attempts, as stored: decision, contract.
async fn decisions_of(app: &TestApp, work: &str) -> Vec<(Value, Value)> {
    sqlx::query_as(
        "SELECT decision, contract FROM work_decisions WHERE work_id = $1::uuid ORDER BY attempt_seq",
    )
    .bind(work)
    .fetch_all(app.store.pool())
    .await
    .unwrap()
}

/// #741 (ADR 0028): whether an attempt met its contract is decided from the control
/// plane's records, kept with the attempt's end, and not made again when the
/// records change afterwards.
#[tokio::test]
async fn a_completion_decision_is_kept_with_the_attempt_and_is_not_made_again() {
    use orbit_contracts::work_contract::{admit, Support};
    use orbit_contracts::work_decision::{Decision, Verdict};
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    let output = make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Decided", 2).await;
    let id = only_work(&app, &duty).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    tick(&app.state).await.unwrap();
    let execution = run_to(&app, duty.agent, "succeeded").await;

    // The run succeeded and says so. Nothing is decided while the delivery may still
    // be made, and nothing is stored.
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["state"], "active", "{body}");
    assert_eq!(body["decisions"], json!([]), "{body}");

    deliver_to(&app, &hook).await;
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "completed", "{body}");
    let shown = &body["decisions"][0];
    assert_eq!(body["decisions"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(shown["attemptSeq"], body["attempts"][0]["seq"], "{body}");
    assert_eq!(shown["outcome"], "completed");
    assert_eq!(shown["evaluators"], json!(["output_delivered.v1"]));
    let decision = &shown["decision"];
    assert_eq!(decision["bound"]["work"], json!(id), "{decision}");
    assert_eq!(
        decision["bound"]["run"],
        json!({ "kind": "execution", "id": execution }),
        "{decision}"
    );
    assert_eq!(decision["goal"], "report");
    assert_eq!(decision["requirements"][0]["state"], "satisfied");
    assert_eq!(decision["facts"][0]["finding"]["output"], json!(output.id));
    assert_eq!(decision["facts"][0]["finding"]["status"], "succeeded");
    // The receiver's address is a secret and what was sent is not evidence: neither
    // is in the record.
    let text = decision.to_string();
    assert!(!text.contains("http"), "{text}");
    assert!(!text.contains("Failed runs"), "{text}");

    // Decided again from what was stored, with the stored clock: the same record.
    let stored = decisions_of(&app, &id).await;
    assert_eq!(stored.len(), 1);
    assert_eq!(&stored[0].0, decision);
    let contract = admit(&stored[0].1, &Support::of_this_build()).unwrap();
    let kept: Decision = serde_json::from_value(stored[0].0.clone()).unwrap();
    assert_eq!(contract.attempt, kept.bound.attempt);
    let Verdict::Final(replayed) = kept.replay(&contract) else {
        panic!("a stored decision replays to a decision");
    };
    assert_eq!(serde_json::to_value(&*replayed).unwrap(), stored[0].0);

    // What it read changes afterwards: the delivery record, the output, the
    // responsibility. A new connection to the same database and another pass of the
    // dispatcher leave the decision and the work as they were.
    sqlx::query("UPDATE output_deliveries SET status = 'failed' WHERE execution_id = $1")
        .bind(execution)
        .execute(app.store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE outputs SET enabled = false WHERE id = $1")
        .bind(output.id)
        .execute(app.store.pool())
        .await
        .unwrap();
    let (status, body) = act(&app, &duty.token, duty.id, "retire").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let reopened = delivery_app().await.unwrap();
    tick(&reopened.state).await.unwrap();
    tick(&app.state).await.unwrap();
    assert_eq!(decisions_of(&reopened, &id).await, stored);
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "completed", "{body}");
    assert_eq!(&body["decisions"][0]["decision"], decision);

    // The row is history: the database refuses to change it or take it away.
    for statement in [
        "UPDATE work_decisions SET outcome = 'not_completed' WHERE work_id = $1::uuid",
        "DELETE FROM work_decisions WHERE work_id = $1::uuid",
    ] {
        let refused = sqlx::query(statement)
            .bind(&id)
            .execute(app.store.pool())
            .await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("a work decision is not")),
            "{statement}: {refused:?}"
        );
    }
    assert_eq!(decisions_of(&app, &id).await, stored);

    // A receiver that refused: the run's success and its text complete nothing, and
    // the decision says which record said no.
    let hook = start_hook().await;
    let output = make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Refused by its receiver", 2).await;
    let id = only_work(&app, &duty).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    tick(&app.state).await.unwrap();
    let execution = run_to(&app, duty.agent, "succeeded").await;
    tick(&app.state).await.unwrap();
    let dead = sqlx::query(
        "UPDATE output_deliveries SET status = 'dead', response_status = 403, \
             last_error = 'receiver said no' \
         WHERE output_id = $1 AND execution_id = $2",
    )
    .bind(output.id)
    .bind(execution)
    .execute(app.store.pool())
    .await
    .unwrap();
    assert_eq!(dead.rows_affected(), 1);
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "failed", "{body}");
    let shown = &body["decisions"][0];
    assert_eq!(shown["outcome"], "not_completed", "{body}");
    assert_eq!(shown["decision"]["requirements"][0]["state"], "denied");
    assert_eq!(
        shown["decision"]["requirements"][0]["evidence"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(shown["reason"], body["work"]["reason"]);
    assert!(!shown["decision"].to_string().contains("receiver said no"));
    assert_eq!(decisions_of(&app, &id).await.len(), 1);

    // Reopened, run again and delivered: the second attempt gets a decision of its
    // own, and the first stays as it was.
    let first = decisions_of(&app, &id).await;
    let (status, body) = control(&app, &duty.token, &duty, &id, "reopen", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();
    run_to(&app, duty.agent, "succeeded").await;
    tick(&app.state).await.unwrap();
    deliver_to(&app, &hook).await;
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "completed", "{body}");
    let both = decisions_of(&app, &id).await;
    assert_eq!(both.len(), 2, "{body}");
    assert_eq!(both[0], first[0]);
    assert_eq!(both[1].0["outcome"], "completed");
    assert_ne!(both[0].0["bound"]["attempt"], both[1].0["bound"]["attempt"]);
    assert_eq!(
        body["decisions"][1]["attemptSeq"],
        body["attempts"][1]["seq"]
    );

    // A delivery that gave up with no answer from the receiver may have arrived:
    // the decision says it is not known, and the work is not completed.
    let duty = admitted(&app, "Never answered", 2).await;
    tick(&app.state).await.unwrap();
    let execution = run_to(&app, duty.agent, "succeeded").await;
    tick(&app.state).await.unwrap();
    // An earlier send was answered with an error and retried; the last send was
    // claimed and its sender never came back. That last send has no answer, so the
    // earlier one's must not make this a refusal.
    sqlx::query(
        "UPDATE output_deliveries SET status = 'sending', attempts = $2, response_status = 500, \
             claim_token = gen_random_uuid(), lease_until = now() - interval '1 second' \
         WHERE execution_id = $1",
    )
    .bind(execution)
    .bind(orbit_store::outputs::MAX_DELIVERY_ATTEMPTS)
    .execute(app.store.pool())
    .await
    .unwrap();
    // While it is being sent nothing is decided.
    tick(&app.state).await.unwrap();
    assert_eq!(detail(&app, &duty).await["decisions"], json!([]));
    deliver_to(&app, &hook).await;
    let (status, answer): (String, Option<i32>) = sqlx::query_as(
        "SELECT status, response_status FROM output_deliveries WHERE execution_id = $1",
    )
    .bind(execution)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    assert_eq!((status.as_str(), answer), ("dead", None));
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "failed", "{body}");
    assert_eq!(body["decisions"][0]["outcome"], "uncertain", "{body}");
    assert_eq!(
        body["decisions"][0]["decision"]["requirements"][0]["state"],
        "uncertain"
    );

    // A run that no longer carries a contract cannot be judged: the attempt fails
    // and no decision is made up for it.
    let duty = admitted(&app, "Lost its contract", 2).await;
    tick(&app.state).await.unwrap();
    let execution = run_to(&app, duty.agent, "succeeded").await;
    sqlx::query("UPDATE executions SET input = input - 'workContract' WHERE id = $1")
        .bind(execution)
        .execute(app.store.pool())
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "failed", "{body}");
    assert_eq!(
        body["work"]["reason"],
        "the run carries no work contract this build decides"
    );
    assert_eq!(body["decisions"], json!([]), "{body}");

    // A decision goes only with its work: deleting the work takes its decisions.
    sqlx::query("DELETE FROM work_items WHERE id = $1::uuid")
        .bind(&id)
        .execute(app.store.pool())
        .await
        .unwrap();
    assert!(decisions_of(&app, &id).await.is_empty());

    // An attempt that ended before its run could be judged has no decision.
    let duty = admitted(&app, "Cancelled before it ran", 2).await;
    let id = only_work(&app, &duty).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    tick(&app.state).await.unwrap();
    let (status, body) = control(&app, &duty.token, &duty, &id, "cancel", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "cancelled", "{body}");
    assert_eq!(body["decisions"], json!([]), "{body}");
    drain(&app).await;
}

/// #740 (ADR 0029): an artifact stored by a run that was started from a work
/// contract is bound to the piece of work, to the contract's attempt, and to the
/// version of the responsibility the work runs under. All are read from the ledger and
/// the run, not from the worker.
#[tokio::test]
async fn an_artifact_of_contract_work_is_bound_to_the_work_and_its_attempt() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Stores its report", 2).await;
    let work = only_work(&app, &duty).await["id"].clone();
    tick(&app.state).await.unwrap();
    let (token, worker_id) = worker(&app, "reports").await;
    let execution = loop {
        let claimed = claim_as(&app, &token, &worker_id)
            .await
            .expect("a queued run");
        let owner: Uuid = sqlx::query_scalar("SELECT agent_id FROM executions WHERE id = $1")
            .bind(claimed)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
        if owner == duty.agent {
            break claimed;
        }
        end_execution(app.store.pool(), claimed, "failed").await;
    };
    let base = format!("/api/v1/worker/executions/{execution}");
    let (status, body) = send(
        &app.router,
        worker_request("POST", &format!("{base}/running"), &token, Some(json!({}))),
    )
    .await;
    assert!(status.is_success(), "{status}: {body}");
    // The responsibility is changed while its work runs. The work goes on under the
    // version it was admitted with, and so does what it stores.
    let responsibility = format!("/api/v1/responsibilities/{}", duty.id);
    let (status, body) = send(&app.router, auth_get(&responsibility, &duty.token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut spec = body["current"]["spec"].clone();
    spec["budgets"]["attemptsPerOccurrence"] = json!(3);
    let (status, body) = send(
        &app.router,
        auth_post(
            &format!("{responsibility}/versions"),
            &duty.token,
            json!({ "expectedVersion": 1, "spec": spec }),
        ),
    )
    .await;
    assert!(status.is_success(), "{status}: {body}");
    assert_eq!(body["current"]["version"], 2, "{body}");
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("{base}/artifacts"),
            &token,
            Some(json!({
                "name": "weekly",
                "kind": "report",
                "version": 1,
                "content": { "title": "Failed runs", "sections": [
                    { "heading": "Failed runs", "body": "None in the last 24 hours." }
                ]},
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["artifact"]["id"].as_str().unwrap().to_owned();
    let (status, detail) = send(
        &app.router,
        auth_get(&format!("/api/v1/artifacts/{id}"), &duty.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let attempt: Value =
        sqlx::query_scalar("SELECT input->'workContract'->'attempt' FROM executions WHERE id = $1")
            .bind(execution)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert!(attempt.is_string());
    assert_eq!(detail["artifact"]["workId"], work, "{detail}");
    assert_eq!(detail["artifact"]["workAttempt"], attempt, "{detail}");
    assert_eq!(detail["artifact"]["teamRunId"], Value::Null);
    let held_to: Value = sqlx::query_scalar(
        "SELECT input->'workContract'->'authority'->'responsibility' FROM executions WHERE id = $1",
    )
    .bind(execution)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    assert_eq!(held_to, json!({ "id": duty.id, "version": 1 }));
    assert_eq!(detail["artifact"]["responsibilityId"], json!(duty.id));
    assert_eq!(detail["artifact"]["responsibilityVersion"], 1, "{detail}");

    // A contract that requires a stored report (the rows are made here; starting one
    // is tested below). Its run stores that one artifact and no other.
    let requires = json!([{ "id": "report", "evaluator": "artifact_stored.v1" }]);
    sqlx::query(
        "UPDATE executions SET input = jsonb_set(input, '{workContract,evidence}', $2) WHERE id = $1",
    )
    .bind(execution)
    .bind(&requires)
    .execute(app.store.pool())
    .await
    .unwrap();
    for (name, kind, expected) in [
        ("draft", "report", StatusCode::UNPROCESSABLE_ENTITY),
        ("report", "plan", StatusCode::UNPROCESSABLE_ENTITY),
        ("report", "report", StatusCode::OK),
    ] {
        let content = if kind == "plan" {
            json!({ "goal": "g", "steps": [{ "id": "s1", "action": "a" }] })
        } else {
            json!({ "title": "t", "sections": [{ "heading": "h", "body": "b" }] })
        };
        let (status, body) = send(
            &app.router,
            worker_request(
                "POST",
                &format!("{base}/artifacts"),
                &token,
                Some(json!({ "name": name, "kind": kind, "version": 1, "content": content })),
            ),
        )
        .await;
        assert_eq!(status, expected, "{name} {kind}: {body}");
        if expected != StatusCode::OK {
            assert_eq!(body["error"]["code"], "artifact_not_declared", "{body}");
        }
    }
    // Such a run waits for a worker that has the tool. A worker of release 0.42.0
    // declares the same guarantees without `serves`, and is not given it.
    let record = app
        .store
        .get_execution(app.org_id, execution)
        .await
        .unwrap();
    let queue = |team_run_id: Option<Uuid>| {
        app.store
            .create_execution(orbit_store::executions::NewExecution {
                org_id: app.org_id,
                agent_id: record.agent_id,
                agent_version_id: record.agent_version_id,
                agent_name: &record.agent_name,
                harness_kind: orbit_domain::HarnessKind::Mock,
                trigger_source: orbit_domain::TriggerSource::Manual,
                placement: "auto",
                trigger_id: None,
                input: record.input.clone(),
                session_ref: None,
                skills: &[],
                timeout_seconds: 60,
                requested_by: None,
                idempotency_key: None,
                team_run_id,
                team_step_index: None,
            })
    };
    // The first run is still with its worker: let the agent have a second one.
    sqlx::query(
        "UPDATE agent_versions
         SET spec = jsonb_set(spec, '{resources,maxConcurrentExecutions}', '5') WHERE id = $1",
    )
    .bind(record.agent_version_id)
    .execute(app.store.pool())
    .await
    .unwrap();
    let queued = queue(None).await.unwrap();
    assert!(
        queued
            .required_guarantees
            .contains(&orbit_domain::guarantees::WORKER_STORES_EVIDENCE.to_owned()),
        "{:?}",
        queued.required_guarantees
    );
    let mut older = current_guarantees();
    older.as_object_mut().unwrap().remove("serves").unwrap();
    let state_of = |id: Uuid| {
        let pool = app.store.pool().clone();
        async move {
            sqlx::query_scalar::<_, String>("SELECT status FROM executions WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    let claim = |guarantees: Value| {
        worker_request(
            "POST",
            "/api/v1/worker/claim",
            &token,
            Some(json!({
                "workerId": worker_id, "harnesses": ["mock"], "target": "local",
                "guarantees": guarantees,
            })),
        )
    };
    loop {
        let (status, body) = send(&app.router, claim(older.clone())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let Some(other) = body["execution"]["execution"]["id"].as_str() else {
            break;
        };
        assert_ne!(other, queued.id.to_string(), "an older worker was given it");
        end_execution(app.store.pool(), other.parse().unwrap(), "failed").await;
    }
    assert_eq!(state_of(queued.id).await, "queued");
    // A current worker is given it.
    let (status, body) = send(&app.router, claim(current_guarantees())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["execution"]["execution"]["id"],
        json!(queued.id),
        "{body}"
    );
    end_execution(app.store.pool(), queued.id, "failed").await;
    // A worker started for that one run sends no claim. It declares when it fetches
    // the context, and an older one ends the run with the reason.
    let (launched, launched_id) =
        super::queue_delivery::profile_worker_token(&app, None, "launched-reports").await;
    let alone = queue(None).await.unwrap();
    app.store
        .claim_execution_for_launch(alone.id, "launched-reports", launched_id)
        .await
        .unwrap()
        .expect("the run is launched");
    let (status, body) = send(
        &app.router,
        super::queue_delivery::context_declaring(&launched, alone.id, Some(older)),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("cannot store the artifact its work contract requires")
            && message.contains("Nothing was run"),
        "{message}"
    );
    assert_eq!(state_of(alone.id).await, "failed");

    // Storing the artifact completes nothing: the work is still running.
    assert_eq!(only_work(&app, &duty).await["state"], "active");
    end_execution(app.store.pool(), execution, "failed").await;
    tick(&app.state).await.unwrap();

    // A step of a team's run from a contract: bound to the step, to the work, and to
    // the attempt its run carries, which is the one the completion decision reads.
    let team = team_admitted(&app, "Team stores its report", 2).await;
    let duty = team.duty();
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    let work = only_work(&app, &duty).await["id"].clone();
    tick(&app.state).await.unwrap();
    let run = team_runs_of(&app, team.team).await[0].0;
    // A team's step declares its own artifacts and is served no tool for the
    // contract's, so it does not wait for a worker that has one.
    let extra = queue(Some(run)).await.unwrap();
    end_execution(app.store.pool(), extra.id, "failed").await;
    let of_team = extra.required_guarantees;
    assert!(
        of_team.contains(&orbit_domain::guarantees::CONTROL_PLANE_NARROWS_TEAM.to_owned())
            && !of_team.contains(&orbit_domain::guarantees::WORKER_STORES_EVIDENCE.to_owned()),
        "{of_team:?}"
    );
    let step: Uuid = sqlx::query_scalar(
        "SELECT execution_id FROM team_steps WHERE run_id = $1 AND execution_id IS NOT NULL",
    )
    .bind(run)
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    let execution = loop {
        let claimed = claim_as(&app, &token, &worker_id)
            .await
            .expect("the team's first step");
        if claimed == step {
            break claimed;
        }
        end_execution(app.store.pool(), claimed, "failed").await;
    };
    let base = format!("/api/v1/worker/executions/{execution}");
    let (status, body) = send(
        &app.router,
        worker_request("POST", &format!("{base}/running"), &token, Some(json!({}))),
    )
    .await;
    assert!(status.is_success(), "{status}: {body}");
    let (status, body) = send(
        &app.router,
        worker_request(
            "POST",
            &format!("{base}/artifacts"),
            &token,
            Some(json!({
                "name": "inventory",
                "kind": "inventory",
                "version": 1,
                "content": { "items": [{ "kind": "run", "name": "none failed" }] },
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stored: (Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<i32>) = sqlx::query_as(
        "SELECT work_id, work_attempt, team_run_id, step_attempt FROM artifacts WHERE id = $1::uuid",
    )
    .bind(body["artifact"]["id"].as_str().unwrap())
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    let carried: String =
        sqlx::query_scalar("SELECT input->'workContract'->>'attempt' FROM team_runs WHERE id = $1")
            .bind(run)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(stored.0.map(|id| json!(id)), Some(work));
    assert_eq!(stored.1.map(|id| id.to_string()), Some(carried));
    assert_eq!((stored.2, stored.3), (Some(run), Some(1)));
    let under: (Option<Uuid>, Option<i32>) = sqlx::query_as(
        "SELECT responsibility_id, responsibility_version FROM artifacts WHERE id = $1::uuid",
    )
    .bind(body["artifact"]["id"].as_str().unwrap())
    .fetch_one(app.store.pool())
    .await
    .unwrap();
    assert_eq!(under, (Some(duty.id), Some(1)));
    end_execution(app.store.pool(), execution, "failed").await;
    turn(&app, run).await;
    tick(&app.state).await.unwrap();
    drain(&app).await;
}

/// Turn the start of work that requires its stored report on or off, as an owner.
async fn set_stored_reports(app: &TestApp, token: &str, on: bool) -> (StatusCode, Value) {
    send(
        &app.router,
        Request::builder()
            .method("PUT")
            .uri("/api/v1/settings/work")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "runStoredReports": on }).to_string()))
            .unwrap(),
    )
    .await
}

/// Claim the agent's run, store a report under `name` when there is one, and end it.
async fn store_and_finish(app: &TestApp, agent: Uuid, name: Option<&str>) -> Uuid {
    let (token, worker_id) = worker(app, "stores").await;
    let execution = loop {
        let claimed = claim_as(app, &token, &worker_id)
            .await
            .expect("a queued run");
        let owner: Uuid = sqlx::query_scalar("SELECT agent_id FROM executions WHERE id = $1")
            .bind(claimed)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
        if owner == agent {
            break claimed;
        }
        end_execution(app.store.pool(), claimed, "failed").await;
    };
    let base = format!("/api/v1/worker/executions/{execution}");
    let mut calls = vec![("running", json!({}))];
    if let Some(name) = name {
        calls.push((
            "artifacts",
            json!({ "name": name, "kind": "report", "version": 1, "content": {
                "title": "Failed runs",
                "sections": [{ "heading": "Failed runs", "body": "None." }]
            }}),
        ));
    }
    calls.push((
        "complete",
        json!({ "status": "succeeded", "output": { "text": "None." } }),
    ));
    for (call, body) in calls {
        let (status, answer) = send(
            &app.router,
            worker_request("POST", &format!("{base}/{call}"), &token, Some(body)),
        )
        .await;
        assert!(status.is_success(), "{call}: {status}: {answer}");
    }
    execution
}

/// #740 (ADR 0028, ADR 0029): work that requires its stored report is started only
/// while the installation says so, and is completed by the artifact its own run stored
/// and by nothing the agent says.
#[tokio::test]
async fn a_stored_report_is_run_only_when_turned_on_and_is_completed_by_its_artifact() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let _changing = WORK_SETTINGS_LOCK.write().await;
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "stored reports").await;
    let stored = json!([{ "id": "report", "evaluator": "artifact_stored.v1" }]);
    let duty_of = |name: &'static str, evidence: Value| {
        let (app, token, owner) = (&app, token.clone(), owner.id);
        async move {
            let agent = agent(app, owner, json!([]), 2).await;
            let spec = with(delivered(name, agent, &[], owner), "/evidence", evidence);
            let (status, body) = create(app, &token, spec).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            (
                body["runsWork"].as_bool().unwrap(),
                Duty {
                    token,
                    id: id_of(&body),
                    agent,
                },
            )
        }
    };

    // Off unless turned on, and only an owner turns it on.
    remove_work_settings(&app).await;
    let (status, body) = send(&app.router, auth_get("/api/v1/settings/work", &token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "runStoredReports": false }));
    let member = app
        .store
        .create_user(
            app.org_id,
            &format!("work-{}@example.com", Uuid::now_v7()),
            "Work",
            orbit_domain::UserRole::Admin,
        )
        .await
        .unwrap();
    let member = token_for(&app.store, app.org_id, member.id, "not an owner").await;
    let (status, body) = set_stored_reports(&app, &member, true).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (runs, off) = duty_of("Stored, off", stored.clone()).await;
    assert!(!runs);
    assert_eq!(occurrence(&app, off.id).await, "work_contracts_not_run");
    let mut request = asked("Stored, asked", off.agent);
    request["evidence"] = stored.clone();
    let (status, body) = ask(&app, &token, "stored-off", request.clone()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // A value this build cannot read is off, not on.
    app.store
        .set_platform_setting("work", &json!({ "runStoredReports": "yes" }), None)
        .await
        .unwrap();
    assert!(!work_runs::stored_reports(&app.state).await.unwrap());
    let (status, body) = set_stored_reports(&app, &token, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // What was refused while it was off stays refused.
    tick(&app.state).await.unwrap();
    assert!(runs_of(&app, off.agent).await.is_empty());
    assert_eq!(only_work(&app, &off).await["outcome"], "refused");
    // An id no artifact can have is not run.
    let dotted = json!([{ "id": "weekly.report", "evaluator": "artifact_stored.v1" }]);
    assert!(!duty_of("Stored, dotted", dotted).await.0);

    // Stored: it needs no output, and completes as soon as the run has ended.
    let (runs, duty) = duty_of("Stored, on", stored.clone()).await;
    assert!(runs);
    assert_eq!(occurrence(&app, duty.id).await, "work_admitted");
    tick(&app.state).await.unwrap();
    let execution = store_and_finish(&app, duty.agent, Some("report")).await;
    let task: String = sqlx::query_scalar("SELECT input->>'task' FROM executions WHERE id = $1")
        .bind(execution)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert!(
        task.ends_with("store the same report as the artifact 'report'.")
            && !task.contains("delivered"),
        "{task}"
    );
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "completed", "{body}");
    let decision = &body["decisions"][0]["decision"];
    assert_eq!(decision["requirements"][0]["state"], "satisfied", "{body}");
    let artifact: Uuid = sqlx::query_scalar("SELECT id FROM artifacts WHERE execution_id = $1")
        .bind(execution)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert_eq!(
        decision["requirements"][0]["evidence"],
        json!([format!("artifact:{artifact}")])
    );
    // The decision holds no text of the report.
    assert!(!decision.to_string().contains("None."), "{decision}");
    // A revocation afterwards does not change what was decided.
    let revoke = |id: Uuid| {
        send(
            &app.router,
            auth_post(
                &format!("/api/v1/artifacts/{id}/revoke"),
                &token,
                json!({ "reason": "test" }),
            ),
        )
    };
    let (status, body) = revoke(artifact).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();
    assert_eq!(only_work(&app, &duty).await["outcome"], "completed");

    // The run succeeded and says so, and stored nothing: not completed.
    let (_, duty) = duty_of("Stored nothing", stored.clone()).await;
    occurrence(&app, duty.id).await;
    tick(&app.state).await.unwrap();
    store_and_finish(&app, duty.agent, None).await;
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "failed", "{body}");
    assert_eq!(
        body["decisions"][0]["decision"]["requirements"][0]["state"],
        "insufficient"
    );

    // Revoked before it was decided: not completed.
    let (_, duty) = duty_of("Stored and revoked", stored.clone()).await;
    occurrence(&app, duty.id).await;
    tick(&app.state).await.unwrap();
    let execution = store_and_finish(&app, duty.agent, Some("report")).await;
    let artifact: Uuid = sqlx::query_scalar("SELECT id FROM artifacts WHERE execution_id = $1")
        .bind(execution)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    let (status, body) = revoke(artifact).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "failed", "{body}");
    assert_eq!(
        body["decisions"][0]["decision"]["requirements"][0]["state"],
        "denied"
    );

    // Turned off while a run goes on: the run is finished and decided, and work that
    // only waited is not started.
    let (_, going) = duty_of("Going on", stored.clone()).await;
    occurrence(&app, going.id).await;
    tick(&app.state).await.unwrap();
    let (_, waiting) = duty_of("Waiting", stored.clone()).await;
    assert_eq!(occurrence(&app, waiting.id).await, "work_admitted");
    let (status, body) = set_stored_reports(&app, &token, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    store_and_finish(&app, going.agent, Some("report")).await;
    tick(&app.state).await.unwrap();
    assert_eq!(only_work(&app, &going).await["outcome"], "completed");
    // Refused when it was to start: no run, and a person may reopen it later.
    let refused = only_work(&app, &waiting).await;
    assert_eq!(refused["outcome"], "failed", "{refused}");
    assert_eq!(refused["reason"], "work_contracts_not_run", "{refused}");
    assert!(runs_of(&app, waiting.agent).await.is_empty());

    // Both required: the artifact alone does not complete it, the delivery is waited
    // for, and a missing output is still refused before anything runs.
    let (status, body) = set_stored_reports(&app, &token, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let both = json!([
        { "id": "report", "evaluator": "artifact_stored.v1" },
        { "id": "delivery", "evaluator": "output_delivered.v1" }
    ]);
    let (_, duty) = duty_of("Both, no output", both.clone()).await;
    occurrence(&app, duty.id).await;
    tick(&app.state).await.unwrap();
    let refused = only_work(&app, &duty).await;
    assert_eq!(refused["outcome"], "failed", "{refused}");
    assert!(
        refused["reason"]
            .as_str()
            .unwrap()
            .contains("no enabled output"),
        "{refused}"
    );
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let (_, duty) = duty_of("Both", both).await;
    occurrence(&app, duty.id).await;
    tick(&app.state).await.unwrap();
    store_and_finish(&app, duty.agent, Some("report")).await;
    tick(&app.state).await.unwrap();
    assert_eq!(only_work(&app, &duty).await["state"], "active");
    deliver_to(&app, &hook).await;
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "completed", "{body}");

    // Asked for once, it runs and completes the same way.
    let (status, body) = ask(&app, &token, "stored-on", request).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["work"]["id"].as_str().unwrap().to_owned();
    tick(&app.state).await.unwrap();
    store_and_finish(&app, off.agent, Some("report")).await;
    tick(&app.state).await.unwrap();
    let (status, body) = work_at(&app, &token, &id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["work"]["outcome"], "completed", "{body}");
    let (status, body) = set_stored_reports(&app, &token, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    drain(&app).await;
}

/// #740: a dispatcher that died between creating a run and recording it leaves a run
/// the ledger does not name yet. A report that run stores meanwhile is bound to no
/// work. Once the run is recorded, its report still counts for the work it was for.
#[tokio::test]
async fn a_report_stored_before_the_ledger_recorded_its_run_completes_the_work() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let _changing = WORK_SETTINGS_LOCK.write().await;
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "stored early").await;
    let (status, body) = set_stored_reports(&app, &token, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let agent = agent(&app, owner.id, json!([]), 2).await;
    let spec = with(
        delivered("Stored early", agent, &[], owner.id),
        "/evidence",
        json!([{ "id": "report", "evaluator": "artifact_stored.v1" }]),
    );
    let (status, body) = create(&app, &token, spec).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let duty = Duty {
        token: token.clone(),
        id: id_of(&body),
        agent,
    };
    assert_eq!(occurrence(&app, duty.id).await, "work_admitted");
    tick(&app.state).await.unwrap();
    let work_id: Uuid = only_work(&app, &duty).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    sqlx::query(
        "UPDATE work_attempts SET execution_id = NULL, started_at = NULL \
         WHERE work_id = $1 AND result IS NULL",
    )
    .bind(work_id)
    .execute(app.store.pool())
    .await
    .unwrap();

    let execution = store_and_finish(&app, agent, Some("report")).await;
    let bound: (Option<Uuid>, Option<Uuid>) =
        sqlx::query_as("SELECT work_id, work_attempt FROM artifacts WHERE execution_id = $1")
            .bind(execution)
            .fetch_one(app.store.pool())
            .await
            .unwrap();
    assert_eq!(bound, (None, None), "the case this test is about");

    sqlx::query("UPDATE work_items SET lease_until = now() - interval '1 second' WHERE id = $1")
        .bind(work_id)
        .execute(app.store.pool())
        .await
        .unwrap();
    // One pass finds the run again and records it, the next one decides.
    tick(&app.state).await.unwrap();
    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(runs_of(&app, agent).await.len(), 1);
    assert_eq!(body["work"]["outcome"], "completed", "{body}");

    let (status, body) = set_stored_reports(&app, &token, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// #740: the decision on a piece of work reads its stored report, so retention leaves the
/// content alone until the work is settled.
#[tokio::test]
async fn a_report_does_not_expire_before_its_work_is_settled() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let _changing = WORK_SETTINGS_LOCK.write().await;
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "retention").await;
    let (status, body) = set_stored_reports(&app, &token, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let agent = agent(&app, owner.id, json!([]), 2).await;
    let spec = with(
        delivered("Kept for the decision", agent, &[], owner.id),
        "/evidence",
        json!([{ "id": "report", "evaluator": "artifact_stored.v1" }]),
    );
    let (status, body) = create(&app, &token, spec).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let duty = Duty {
        token: token.clone(),
        id: id_of(&body),
        agent,
    };
    assert_eq!(occurrence(&app, duty.id).await, "work_admitted");
    tick(&app.state).await.unwrap();
    let execution = store_and_finish(&app, agent, Some("report")).await;
    let report: Uuid = sqlx::query_scalar("SELECT id FROM artifacts WHERE execution_id = $1")
        .bind(execution)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    let named = super::artifacts::aged_copy(&app, report, true).await;
    let unnamed = super::artifacts::aged_copy(&app, report, false).await;

    super::artifacts::expire_after_a_year(&app).await;
    for old in [named, unnamed] {
        assert!(
            super::artifacts::has_content(&app, old).await,
            "the run has ended and the work is not settled"
        );
    }

    tick(&app.state).await.unwrap();
    let body = detail(&app, &duty).await;
    assert_eq!(body["work"]["outcome"], "completed", "{body}");
    super::artifacts::expire_after_a_year(&app).await;
    for old in [named, unnamed] {
        assert!(!super::artifacts::has_content(&app, old).await);
    }

    let (status, body) = set_stored_reports(&app, &token, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn daily_budget_serializes_dispatch_across_the_repeated_hour() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let owner = owner_user(&app).await;
    let token = token_for(&app.store, app.org_id, owner.id, "budget").await;
    let agent = agent(&app, owner.id, json!([]), 2).await;
    let spec = with(
        delivered("One daily report", agent, &[], owner.id),
        "/budgets/occurrencesPerDay",
        json!(1),
    );
    let (status, body) = create(&app, &token, spec).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = id_of(&body);
    // 02:00 occurs twice in Amsterdam. The third instant is local midnight.
    sqlx::query("INSERT INTO responsibility_occurrences (org_id,responsibility_id,version,scheduled_at)
      SELECT $1,$2,1,t FROM unnest(ARRAY['2026-10-25 00:00Z'::timestamptz,'2026-10-25 01:00Z','2026-10-25 23:00Z']) t")
      .bind(app.org_id).bind(id).execute(app.store.pool()).await.unwrap();
    let next = || async {
        app.store
            .next_pending_occurrence(Some(app.org_id))
            .await
            .unwrap()
            .unwrap()
    };
    let (a, b) = (next().await, next().await);
    let dispatch = |pending| orbit_api::background::dispatch_occurrence(&app.state, pending);
    let (a, b) = tokio::join!(dispatch(a), dispatch(b));
    let mut outcomes = [a.unwrap(), b.unwrap()];
    outcomes.sort();
    assert_eq!(outcomes, ["daily_budget_exhausted", "work_admitted"]);
    assert_eq!(dispatch(next().await).await.unwrap(), "work_admitted");
    assert_eq!(work(&app, &token, id).await.len(), 2);
    let (status, _) = act(&app, &token, id, "retire").await;
    assert_eq!(status, StatusCode::OK);
    tick(&app.state).await.unwrap();
}

#[tokio::test]
async fn owner_loss_during_agent_and_team_runs_stops_work_without_retry() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let owner = owner_user(&app).await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let duty = admitted(&app, "Owner disabled", 2).await;
    tick(&app.state).await.unwrap();
    let execution = runs_of(&app, duty.agent).await[0].0;
    let (token, worker_id) = worker(&app, "disabled-owner").await;
    assert_eq!(claim_as(&app, &token, &worker_id).await, Some(execution));
    // Another owner stays: the last active owner cannot be deactivated.
    app.store
        .ensure_user(
            app.org_id,
            "second-owner@test.local",
            "Second owner",
            UserRole::Owner,
        )
        .await
        .unwrap();
    app.store
        .set_user_status(app.org_id, owner.id, "disabled")
        .await
        .unwrap();
    let request = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/worker/executions/{execution}/context"))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(&app.router, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("owner_lost"));
    tick(&app.state).await.unwrap();
    let cancel: bool = sqlx::query_scalar("SELECT cancel_requested FROM executions WHERE id=$1")
        .bind(execution)
        .fetch_one(app.store.pool())
        .await
        .unwrap();
    assert!(cancel);
    end_execution(app.store.pool(), execution, "cancelled").await;
    app.store
        .set_user_status(app.org_id, owner.id, "active")
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    assert_eq!(detail(&app, &duty).await["work"]["outcome"], "cancelled");
    assert_eq!(runs_of(&app, duty.agent).await.len(), 1);

    let team = team_admitted(&app, "Team owner demoted", 2).await;
    super::output_delivery::make_output_of(&app, &hook, "webhook", Some(team.team)).await;
    tick(&app.state).await.unwrap();
    assert_eq!(team_runs_of(&app, team.team).await[0].1, "running");
    app.store
        .set_user_role(app.org_id, owner.id, UserRole::Viewer)
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    assert_eq!(team_runs_of(&app, team.team).await[0].1, "cancelled");
    app.store
        .set_user_role(app.org_id, owner.id, UserRole::Owner)
        .await
        .unwrap();
    tick(&app.state).await.unwrap();
    let body = detail(&app, &team.duty()).await;
    assert_eq!(body["work"]["outcome"], "cancelled", "{body}");
    assert!(
        body["transitions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["reason"] == "permission_revoked"),
        "{body}"
    );
    assert_eq!(team_runs_of(&app, team.team).await.len(), 1);
    drain(&app).await;
}

struct PendingRead {
    duty: Duty,
    execution: Uuid,
    approval: Uuid,
    token: String,
    worker_id: String,
}

async fn pending_read(app: &TestApp) -> PendingRead {
    let duty = admitted(app, "Readiness check", 1).await;
    let (a, b) = tokio::join!(tick(&app.state), tick(&app.state));
    a.unwrap();
    b.unwrap();
    let (token, worker_id) = worker(app, "reader").await;
    let execution = claim_as(app, &token, &worker_id).await.unwrap();
    assert_eq!(runs_of(app, duty.agent).await[0].0, execution);
    let base = format!("/api/v1/worker/executions/{execution}");
    let post =
        |path: &str, body| worker_request("POST", &format!("{base}/{path}"), &token, Some(body));
    assert!(send(&app.router, post("running", json!({})))
        .await
        .0
        .is_success());
    let approval = app
        .store
        .create_approval(
            app.org_id,
            execution,
            json!({"action":"review"}),
            Some(chrono::Utc::now() + chrono::Duration::minutes(15)),
        )
        .await
        .unwrap();
    PendingRead {
        duty,
        execution,
        approval: approval.id,
        token,
        worker_id,
    }
}

async fn heartbeat_read(app: &TestApp, token: &str, worker_id: &str, execution: Uuid) {
    let beat = json!({
        "workerId": worker_id, "harnesses": ["mock"], "target":"local",
        "bootId": Uuid::now_v7(), "startedAt": chrono::Utc::now()-chrono::Duration::minutes(2),
        "activeExecutionIds": [execution]
    });
    let (status, _) = send(
        &app.router,
        worker_request("POST", "/api/v1/worker/heartbeat", token, Some(beat)),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// Simulate a gap longer than the heartbeat threshold without relying on wall time.
/// A delayed success must never turn failed work into an acknowledged report.
#[tokio::test]
async fn lost_owner_cannot_finish_work_or_keep_a_decision_alive() {
    let Some(app) = delivery_app().await else {
        return;
    };
    let _guard = guard().lock().await;
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let PendingRead {
        duty,
        execution,
        approval,
        token,
        worker_id,
    } = pending_read(&app).await;
    let reap = || app.store.reap_orphaned_executions_for_org(app.org_id, 90);
    assert!(reap().await.unwrap().is_empty());
    sqlx::query("UPDATE executions SET started_at = now() - interval '100 seconds' WHERE id = $1")
        .bind(execution)
        .execute(app.store.pool())
        .await
        .unwrap();
    // The run's age alone cannot invalidate its decision. Reconnect in time.
    heartbeat_read(&app, &token, &worker_id, execution).await;
    assert!(reap().await.unwrap().is_empty());
    let base = format!("/api/v1/worker/executions/{execution}");
    let post =
        |path: &str, body| worker_request("POST", &format!("{base}/{path}"), &token, Some(body));
    let decision = || {
        sqlx::query_scalar::<_, String>("SELECT status FROM approvals WHERE id = $1")
            .bind(approval)
            .fetch_one(app.store.pool())
    };
    assert_eq!(decision().await.unwrap(), "pending");
    sqlx::query("UPDATE worker_heartbeats SET last_heartbeat_at = now() - interval '100 seconds' WHERE worker_id = $1")
        .bind(&worker_id).execute(app.store.pool()).await.unwrap();
    let (a, b) = tokio::join!(reap(), reap());
    let ended = a.unwrap().into_iter().chain(b.unwrap()).collect::<Vec<_>>();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].id, execution);
    assert_eq!(ended[0].error.as_ref().unwrap()["code"], "worker_lost");
    assert_eq!(decision().await.unwrap(), "expired");
    let (status, body) = send(
        &app.router,
        post(
            "complete",
            json!({"status":"succeeded","output":{"text":"stale success"}}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["updated"], false);
    let (a, b) = tokio::join!(tick(&app.state), tick(&app.state));
    a.unwrap();
    b.unwrap();
    let runs = runs_of(&app, duty.agent).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].1, "failed");
    assert_eq!(only_work(&app, &duty).await["outcome"], "failed");
    drain(&app).await;
    assert_eq!(hook.count(), 0);
}

// These two processes share only the disposable database. Do not retain tokens
// or inject timestamps to make the heartbeat expire.
#[tokio::test]
#[ignore = "scripts/test-decision-restart.sh --worker-loss"]
async fn seed_interrupted_read() {
    let app = delivery_app().await.expect("disposable database");
    let hook = start_hook().await;
    make_output(&app, &hook, "webhook").await;
    let read = pending_read(&app).await;
    heartbeat_read(&app, &read.token, &read.worker_id, read.execution).await;
    let queued = admitted(&app, "Queued check", 1).await;
    tick(&app.state).await.unwrap();
    let runs = runs_of(&app, queued.agent).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].1, "queued");
}

#[tokio::test]
#[ignore = "scripts/test-decision-restart.sh --worker-loss"]
async fn recover_interrupted_read() {
    let org: Uuid = std::env::var("ORBIT_TEST_RESTART_ORG")
        .unwrap()
        .parse()
        .unwrap();
    let app = delivery_app().await.expect("disposable database");
    let pool = app.store.pool();
    let (approval, execution): (Uuid, Uuid) = sqlx::query_as(
        "SELECT a.id, e.id FROM approvals a JOIN executions e ON e.id=a.execution_id
         JOIN worker_heartbeats h ON e.worker_id=h.worker_id
         WHERE a.org_id=$1 AND a.status='pending' AND a.expires_at > now()
         AND h.last_heartbeat_at < now() - interval '90 seconds'",
    )
    .bind(org)
    .fetch_one(pool)
    .await
    .unwrap();
    let queued: Uuid =
        sqlx::query_scalar("SELECT id FROM executions WHERE org_id=$1 AND status='queued'")
            .bind(org)
            .fetch_one(pool)
            .await
            .unwrap();
    let reap = || app.store.reap_orphaned_executions_for_org(org, 90);
    let (a, b) = tokio::join!(reap(), reap());
    let ended = a.unwrap().into_iter().chain(b.unwrap()).collect::<Vec<_>>();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].id, execution);
    assert_eq!(ended[0].error.as_ref().unwrap()["code"], "worker_lost");
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM approvals WHERE id=$1")
            .bind(approval)
            .fetch_one(pool)
            .await
            .unwrap(),
        "expired"
    );
    let (a, b) = tokio::join!(tick(&app.state), tick(&app.state));
    a.unwrap();
    b.unwrap();
    let rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id,status FROM executions WHERE org_id=$1 ORDER BY status")
            .bind(org)
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        rows,
        vec![
            (execution, "failed".to_owned()),
            (queued, "queued".to_owned())
        ]
    );
}
