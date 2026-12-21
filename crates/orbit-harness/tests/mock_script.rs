//! The mock harness's `notes` script against a stand-in for the worker's tool broker.
//!
//! The stand-in answers like the broker does: a tool list, an MCP text result, a tool
//! error for a rejected approval and HTTP 403 for a policy refusal. That the real broker
//! decides correctly is tested in `services/worker`.

use std::sync::{Arc, Mutex};

use orbit_domain::{ExecutionStatus, HarnessKind};
use orbit_harness::registry::HarnessRegistry;
use orbit_harness::testing::anthropic::{serve, Reply};
use orbit_harness::testing::execution_request;
use serde_json::{json, Value};

/// How the stand-in answers `mock_notes_create`.
#[derive(Clone, Copy)]
enum Write {
    Allowed,
    Rejected,
    Expired,
    Forbidden,
    /// `notes.create` is not on the agent's list, so the tool is not served.
    NotServed,
}

fn text(value: Value, is_error: bool) -> Reply {
    Reply::json(
        200,
        json!({ "content": [{ "type": "text", "text": value.to_string() }], "isError": is_error }),
    )
}

/// Returns the broker's URL and the calls it received, in order.
fn broker(write: Write) -> (String, Arc<Mutex<Vec<Value>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let url = serve(move |method, path, body| match (method, path) {
        ("GET", "/tools") => {
            let mut tools = vec![json!({ "name": "mock_notes_list" })];
            if !matches!(write, Write::NotServed) {
                tools.push(json!({ "name": "mock_notes_create" }));
            }
            Reply::json(200, json!({ "tools": tools }))
        }
        ("POST", "/tools/call") => {
            seen.lock().unwrap().push(body.clone());
            match (body["name"].as_str().unwrap_or_default(), write) {
                ("mock_notes_list", _) => text(
                    json!({ "notes": [
                        { "id": 1, "title": "Renew the certificate", "body": "Before Friday." },
                        { "id": 2, "title": "Order a spare disk", "body": "" },
                    ]}),
                    false,
                ),
                ("mock_notes_create", Write::Allowed) => text(
                    json!({ "note": { "id": 3, "title": body["arguments"]["title"] } }),
                    false,
                ),
                ("mock_notes_create", Write::Rejected) => text(
                    json!({ "error": "capability 'notes.create' requires approval; request rejected" }),
                    true,
                ),
                ("mock_notes_create", Write::Expired) => text(
                    json!({ "error": "capability 'notes.create' requires approval; request expired" }),
                    true,
                ),
                ("mock_notes_create", Write::Forbidden) => Reply::json(
                    403,
                    json!({ "error": "capability 'notes.create' is not allowed by policy" }),
                ),
                _ => Reply::json(403, json!({ "error": "tool is not allowed" })),
            }
        }
        _ => Reply::json(404, json!({ "error": "not found" })),
    });
    (url, calls)
}

async fn run(config: Value) -> orbit_contracts::ExecutionOutcome {
    let adapter = HarnessRegistry::builtin()
        .require(HarnessKind::Mock)
        .unwrap();
    let mut request = execution_request(adapter.as_ref(), "Tidy the notes");
    request.harness_config = config;
    adapter.execute(request).await.unwrap()
}

fn scripted(url: &str) -> Value {
    json!({
        "stepDelayMs": 0,
        "script": "notes",
        "orbitMcp": {
            "command": ["orbit-worker", "mcp-broker"],
            "environment": { "ORBIT_BROKER_URL": url, "ORBIT_BROKER_TOKEN": "test-token" }
        }
    })
}

#[tokio::test]
async fn the_script_reads_then_asks_for_one_write_and_reports_it() {
    let (url, calls) = broker(Write::Allowed);
    let outcome = run(scripted(&url)).await;
    assert_eq!(outcome.status, ExecutionStatus::Succeeded);
    let output = outcome.output.unwrap();
    assert_eq!(output["decision"], "written");
    assert_eq!(output["notesRead"], 2);
    assert_eq!(output["note"]["id"], 3);
    assert_eq!(output["proposed"]["title"], "Summary of 2 notes");
    let summary = output["summary"].as_str().unwrap();
    assert!(summary.starts_with("Read 2 notes."), "{summary}");
    assert!(summary.contains("the note was created"), "{summary}");

    // One read, then one write that carries exactly the proposal. Nothing else.
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["name"], "mock_notes_list");
    assert_eq!(calls[1]["name"], "mock_notes_create");
    assert_eq!(calls[1]["arguments"], output["proposed"]);
    assert_eq!(
        calls[1]["arguments"]["body"],
        "Open items: Renew the certificate; Order a spare disk."
    );
}

#[tokio::test]
async fn a_refused_write_ends_the_run_with_a_clear_result_and_writes_nothing() {
    for (write, decision, phrase) in [
        (Write::Rejected, "rejected", "A person rejected it"),
        (Write::Expired, "expired", "Nobody decided in time"),
        (Write::Forbidden, "refused", "not allowed by policy"),
    ] {
        let (url, calls) = broker(write);
        let outcome = run(scripted(&url)).await;
        assert_eq!(outcome.status, ExecutionStatus::Succeeded, "{decision}");
        let output = outcome.output.unwrap();
        assert_eq!(output["decision"], decision);
        assert!(output["note"].is_null());
        let summary = output["summary"].as_str().unwrap();
        assert!(summary.contains(phrase), "{summary}");
        assert!(summary.contains("nothing was written"), "{summary}");
        // The write was asked for once and not tried again.
        assert_eq!(calls.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn without_the_write_capability_the_script_only_reads() {
    let (url, calls) = broker(Write::NotServed);
    let outcome = run(scripted(&url)).await;
    assert_eq!(outcome.status, ExecutionStatus::Succeeded);
    let output = outcome.output.unwrap();
    assert_eq!(output["decision"], "not_allowed");
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_script_fails_loudly_without_a_broker() {
    // No bridge: the run has no tool broker. The old canned summary would hide that.
    let outcome = run(json!({ "stepDelayMs": 0, "script": "notes" })).await;
    assert_eq!(outcome.status, ExecutionStatus::Failed);
    let error = outcome.error.unwrap();
    assert!(error.message.contains("tool broker"), "{}", error.message);
    assert!(outcome.output.is_none());

    // A broker that is gone is a failure too, and the token is not in the message.
    let mut config = scripted("http://127.0.0.1:1");
    config["orbitMcp"]["environment"]["ORBIT_BROKER_TOKEN"] = json!("never-printed");
    let outcome = run(config).await;
    assert_eq!(outcome.status, ExecutionStatus::Failed);
    let message = outcome.error.unwrap().message;
    assert!(message.contains("did not answer"), "{message}");
    assert!(!message.contains("never-printed"));
}

#[tokio::test]
async fn the_script_runs_only_when_the_harness_config_asks_for_it() {
    // A bridge alone changes nothing, and neither does the word in the task.
    let (url, calls) = broker(Write::Allowed);
    let mut config = scripted(&url);
    config.as_object_mut().unwrap().remove("script");
    let outcome = run(config).await;
    let output = outcome.output.unwrap();
    assert!(output["summary"]
        .as_str()
        .unwrap()
        .starts_with("Mock harness processed"));
    assert!(output.get("decision").is_none());
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn only_the_notes_script_is_a_valid_setting() {
    let adapter = HarnessRegistry::builtin()
        .require(HarnessKind::Mock)
        .unwrap();
    for (settings, valid) in [
        (json!({ "script": "notes" }), true),
        (json!({}), true),
        (json!({ "script": "shell" }), false),
        (json!({ "script": 1 }), false),
    ] {
        let report = adapter
            .validate_config(&orbit_contracts::HarnessConfig {
                kind: HarnessKind::Mock,
                settings: settings.clone(),
            })
            .await;
        assert_eq!(report.issues.is_empty(), valid, "{settings}");
    }
}
