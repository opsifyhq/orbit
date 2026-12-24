//! The seeded demo from start to decision (#950): the real control plane in this
//! process, the real demo seed, a worker that claims the run, the mock harness, the
//! tool broker and the mock connector's notes. Only the worker process boundary and the
//! web app are left out.

use std::sync::Arc;
use std::time::Duration;

use orbit_domain::UserRole;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::client::WorkerClient;
use crate::runner::{claim_and_dispatch, WorkerState};

/// The token `test_api::serve` accepts for its one user.
const USER_TOKEN: &str = "failover-dev-token";

struct Demo {
    base_url: String,
    http: reqwest::Client,
    state: WorkerState,
    notes_agent: Uuid,
    shutdown: tokio_util::sync::CancellationToken,
    _workspaces: tempfile::TempDir,
}

impl Drop for Demo {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
        self.shutdown.cancel();
    }
}

impl Demo {
    /// `None` without `ORBIT_TEST_DATABASE_URL`: the test is skipped. CI sets it.
    async fn start() -> Option<Self> {
        let url = orbit_store::test_database_url()?;
        let store = orbit_store::Store::connect(&url, 5).await.expect("connect");
        store.migrate().await.expect("migrate");
        // What the API's start-up does before it seeds the demo.
        for manifest in orbit_api::connectors::builtin_manifests() {
            store.upsert_connector_manifest(&manifest).await.unwrap();
        }
        for descriptor in orbit_harness::HarnessRegistry::builtin().descriptors() {
            store.upsert_harness_descriptor(&descriptor).await.unwrap();
        }
        let org = store
            .create_organization(
                &format!("demo-{}", Uuid::now_v7()),
                "Demo",
                orbit_domain::OrganizationMode::Personal,
            )
            .await
            .unwrap();
        let user = store
            .ensure_user(org.id, "demo@test.local", "Demo", UserRole::Owner)
            .await
            .unwrap();
        // The real seed, into an organization as empty as a fresh installation's.
        assert!(orbit_api::demo::seed(&store, org.id).await.unwrap());

        let shutdown = tokio_util::sync::CancellationToken::new();
        let base_url = crate::test_api::serve(store.clone(), &org, &user, shutdown.clone()).await;

        let issued = orbit_security::issue_worker_token();
        store
            .create_worker_token(
                org.id,
                None,
                "demo-worker",
                &issued.prefix,
                &issued.hash,
                &["mock".to_string()],
            )
            .await
            .unwrap();
        let workspaces = tempfile::tempdir().unwrap();
        let state = WorkerState {
            worker_id: "demo-worker".into(),
            boot_id: Uuid::now_v7(),
            boot_started_at: chrono::Utc::now(),
            client: WorkerClient::new(&base_url, &issued.token).unwrap(),
            registry: Arc::new(orbit_harness::HarnessRegistry::builtin()),
            workspace_root: workspaces.path().to_path_buf(),
            harnesses: vec!["mock".into()],
            concurrency: 4,
            execution_driver: "process".into(),
            target: "local".into(),
            profile_agent_ids: Vec::new(),
            allow_web_search: false,
            allow_web_fetch: false,
            native_tool_permissions: Value::Null,
            active: Default::default(),
            shutdown: tokio_util::sync::CancellationToken::new(),
            retry: crate::retry::RetryPolicy::lifecycle(),
            instances: None,
        };

        let mut demo = Self {
            base_url,
            http: reqwest::Client::new(),
            state,
            notes_agent: Uuid::nil(),
            shutdown,
            _workspaces: workspaces,
        };
        let seeded = demo.get("settings/demo").await;
        let notes_agent = seeded["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["name"] == orbit_api::demo::NOTES_AGENT_NAME)
            .and_then(|agent| agent["id"].as_str())
            .and_then(|id| Uuid::parse_str(id).ok())
            .expect("the notes agent is seeded");
        demo.notes_agent = notes_agent;
        Some(demo)
    }

    async fn get(&self, path: &str) -> Value {
        let response = self
            .http
            .get(format!("{}/api/v1/{path}", self.base_url))
            .bearer_auth(USER_TOKEN)
            .send()
            .await
            .unwrap();
        assert!(
            response.status().is_success(),
            "GET {path}: {}",
            response.status()
        );
        response.json().await.unwrap()
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        let response = self
            .http
            .post(format!("{}/api/v1/{path}", self.base_url))
            .bearer_auth(USER_TOKEN)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        assert!(status.is_success(), "POST {path}: {status} {body}");
        body
    }

    /// What the quick start does: start a run of the notes agent. Then a worker
    /// claims it. Returns the execution id.
    async fn start_run(&self) -> String {
        let run = self
            .post(
                &format!("agents/{}/executions", self.notes_agent),
                json!({ "task": "Tidy the notes", "harness": "mock" }),
            )
            .await;
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        claim_and_dispatch(
            &self.state,
            &semaphore,
            Duration::from_millis(10),
            &self.state.shutdown,
        )
        .await
        .unwrap();
        run["id"].as_str().unwrap().to_string()
    }

    /// The run's pending approval, once the run waits for it.
    async fn waiting_approval(&self, execution: &str) -> Value {
        for _ in 0..200 {
            let pending = self.get("approvals?status=pending").await;
            let found = pending["items"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|approval| approval["executionId"] == execution)
                .cloned();
            if let Some(approval) = found {
                return approval;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let run = self.get(&format!("executions/{execution}")).await;
        panic!("no approval was raised; the run is {}", run["status"]);
    }

    async fn finished(&self, execution: &str) -> Value {
        for _ in 0..200 {
            let run = self.get(&format!("executions/{execution}")).await;
            if matches!(
                run["status"].as_str(),
                Some("succeeded" | "failed" | "cancelled" | "timed_out" | "rejected")
            ) {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the run did not finish");
    }

    async fn event_messages(&self, execution: &str) -> Vec<String> {
        let events = self
            .get(&format!("executions/{execution}/events?limit=200"))
            .await;
        events
            .get("items")
            .unwrap_or(&events)
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|event| event["message"].as_str().map(str::to_string))
            .collect()
    }
}

/// A seeded demo with no model key and no account: the agent reads, proposes a change
/// and waits in Approvals. Approving finishes the run and the note exists. Rejecting
/// ends the next run with a clear result and writes nothing.
#[tokio::test]
async fn the_seeded_demo_waits_for_an_approval_and_follows_the_decision() {
    let Some(demo) = Demo::start().await else {
        return;
    };

    // First run: approve.
    let execution = demo.start_run().await;
    let approval = demo.waiting_approval(&execution).await;
    let run = demo.get(&format!("executions/{execution}")).await;
    // The run is held, not finished. (The platform keeps such a run `running` today.)
    assert!(
        matches!(
            run["status"].as_str(),
            Some("running" | "awaiting_approval")
        ),
        "{run}"
    );
    // The platform asked, through the broker: the action names the capability, the
    // connection and exactly what would be written.
    let action = &approval["requestedAction"];
    assert_eq!(action["capability"], "notes.create");
    assert_eq!(action["connector"], "mock");
    assert_eq!(
        action["connectionName"],
        orbit_api::demo::NOTES_CONNECTION_NAME
    );
    assert_eq!(action["effect"], "write");
    assert_eq!(action["arguments"]["title"], "Summary of 3 notes");
    // Nothing is written while the approval is pending.
    let messages = demo.event_messages(&execution).await;
    assert!(
        messages.iter().any(|m| m == "notes.list executed"),
        "{messages:?}"
    );
    assert!(!messages
        .iter()
        .any(|m| m.starts_with("notes.create executed")));

    let approval_id = approval["id"].as_str().unwrap();
    demo.post(&format!("approvals/{approval_id}/approve"), json!({}))
        .await;
    let run = demo.finished(&execution).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    assert_eq!(run["output"]["decision"], "written");
    assert_eq!(run["output"]["note"]["id"], 4);
    let summary = run["output"]["summary"].as_str().unwrap();
    assert!(summary.contains("the note was created"), "{summary}");
    let messages = demo.event_messages(&execution).await;
    assert!(
        messages
            .iter()
            .any(|m| m.starts_with("notes.create executed after approval")),
        "{messages:?}"
    );

    // Second run: the note of the first run is there to read, and this time a person
    // says no.
    let execution = demo.start_run().await;
    let approval = demo.waiting_approval(&execution).await;
    assert_eq!(
        approval["requestedAction"]["arguments"]["title"],
        "Summary of 4 notes"
    );
    let approval_id = approval["id"].as_str().unwrap();
    demo.post(
        &format!("approvals/{approval_id}/reject"),
        json!({ "comment": "Not needed" }),
    )
    .await;
    let run = demo.finished(&execution).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    assert_eq!(run["output"]["decision"], "rejected");
    assert_eq!(run["output"]["notesRead"], 4);
    assert!(run["output"]["note"].is_null());
    let summary = run["output"]["summary"].as_str().unwrap();
    assert!(
        summary.contains("A person rejected it, so nothing was written"),
        "{summary}"
    );
    let messages = demo.event_messages(&execution).await;
    assert!(!messages
        .iter()
        .any(|m| m.starts_with("notes.create executed")));

    // With both runs finished the demo can be removed in one action.
    let response = demo
        .http
        .delete(format!("{}/api/v1/settings/demo", demo.base_url))
        .bearer_auth(USER_TOKEN)
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    let removed: Value = response.json().await.unwrap();
    assert_eq!(removed["removedAgents"].as_array().unwrap().len(), 2);
    assert_eq!(removed["removedConnections"].as_array().unwrap().len(), 1);
}
