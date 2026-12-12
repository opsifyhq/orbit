//! The long-running instance contract (`orbit_contracts::HarnessInstance`). The mock
//! adapter implements it; every other built-in adapter is verified to refuse. The scripted
//! instance below also covers a harness that dies, which the mock cannot do.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use orbit_contracts::{
    ExecutionOutcome, ExecutionRequest, HarnessAdapter, HarnessCapabilities, HarnessConfig,
    HarnessDescriptor, HarnessError, HarnessEvent, HarnessHealth, HarnessInstance, InstanceRequest,
    InstanceState, InstanceStatus, TurnRequest,
};
use orbit_domain::{
    ExecutionMode, ExecutionStatus, HarnessKind, ImplementationStatus, ValidationReport,
};
use orbit_harness::registry::HarnessRegistry;
use orbit_harness::testing::{assert_instance_contract, instance_request, turn_request};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// An adapter either implements instances and offers the mode, or refuses to start one.
/// A planned descriptor may describe the mode it is meant to get; it still refuses.
/// An adapter that drives a real harness is pointed at a binary that does not exist, so
/// the test starts nothing on the machine it runs on: such an adapter may fail only
/// because its harness is not installed.
#[tokio::test]
async fn adapters_start_an_instance_only_when_they_implement_it() {
    let registry = HarnessRegistry::builtin();
    for kind in HarnessKind::ALL {
        let adapter = registry.require(kind).unwrap();
        let descriptor = adapter.descriptor();
        let offered = descriptor
            .capabilities
            .supports_mode(ExecutionMode::LongRunning);
        let available = descriptor.implementation_status == ImplementationStatus::Available;
        let mut request = instance_request(None);
        if kind != HarnessKind::Mock {
            request.harness_config =
                serde_json::json!({ "binary": "/nonexistent/orbit-no-such-harness" });
        }
        match adapter.start_instance(request).await {
            Ok(instance) => {
                assert!(
                    offered && available,
                    "{kind} starts an instance it does not offer"
                );
                instance.stop(Duration::from_millis(50)).await;
            }
            Err(error) if offered && available => {
                assert_eq!(
                    error.kind,
                    orbit_contracts::HarnessErrorKind::Unavailable,
                    "{kind} offers long-running mode; without its harness it is unavailable, not unsupported: {error}"
                );
            }
            Err(error) => {
                assert_eq!(error.kind, orbit_contracts::HarnessErrorKind::Unsupported);
            }
        }
    }
}

#[tokio::test]
async fn mock_instance_satisfies_the_contract() {
    let adapter = HarnessRegistry::builtin()
        .require(HarnessKind::Mock)
        .unwrap();
    assert_instance_contract(adapter, serde_json::json!({ "slowMs": 1500 }), "slow task").await;
}

#[tokio::test]
async fn scripted_instance_satisfies_the_contract() {
    assert_instance_contract(
        Arc::new(ScriptedAdapter),
        serde_json::json!({}),
        "slow task",
    )
    .await;
}

#[tokio::test]
async fn a_dead_harness_is_reported_and_not_restarted_by_the_instance() {
    let adapter = ScriptedAdapter;
    let request = instance_request(None);
    let version = request.agent_version_id;
    let instance = adapter.start_instance(request).await.unwrap();
    instance
        .run_turn(turn_request(version, "crash the harness"))
        .await
        .expect_err("the turn that hits the crash fails");

    let status = instance.status().await;
    assert_eq!(status.state, InstanceState::Failed);
    assert!(status.state.is_terminal());
    assert!(
        status.session_ref.is_some(),
        "the session survives for a replacement instance"
    );
    let error = instance
        .run_turn(turn_request(version, "next"))
        .await
        .expect_err("a failed instance takes no turn");
    assert!(error.retryable, "the owner restarts and retries");
    // Stopping a dead instance reports that it had failed.
    assert_eq!(
        instance.stop(Duration::from_millis(50)).await.state,
        InstanceState::Failed
    );
}

struct ScriptedAdapter;

#[async_trait::async_trait]
impl HarnessAdapter for ScriptedAdapter {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Mock
    }

    fn descriptor(&self) -> HarnessDescriptor {
        HarnessDescriptor {
            kind: HarnessKind::Mock,
            name: "Scripted instance (test only)".into(),
            description: "In-memory long-running instance for contract tests.".into(),
            capabilities: HarnessCapabilities {
                supports_resume: true,
                supports_instances: true,
                execution_modes: vec![ExecutionMode::LongRunning],
                ..Default::default()
            },
            implementation_status: ImplementationStatus::Scaffolded,
            config_schema: serde_json::json!({}),
            docs_url: None,
        }
    }

    async fn validate_config(&self, _config: &HarnessConfig) -> ValidationReport {
        ValidationReport::default()
    }

    async fn health(&self, _config: &HarnessConfig) -> Result<HarnessHealth, HarnessError> {
        Ok(HarnessHealth::healthy())
    }

    async fn execute(&self, _request: ExecutionRequest) -> Result<ExecutionOutcome, HarnessError> {
        Err(HarnessError::unsupported("on-demand execution"))
    }

    async fn start_instance(
        &self,
        request: InstanceRequest,
    ) -> Result<Box<dyn HarnessInstance>, HarnessError> {
        Ok(Box::new(ScriptedInstance {
            instance_id: request.instance_id,
            agent_version_id: request.agent_version_id,
            started_at: Utc::now(),
            session_ref: request
                .session_ref
                .unwrap_or_else(|| format!("scripted-{}", request.instance_id)),
            shutdown: CancellationToken::new(),
            inner: Mutex::new(Inner {
                state: InstanceState::Idle,
                turns_completed: 0,
            }),
        }))
    }
}

struct Inner {
    state: InstanceState,
    turns_completed: u64,
}

struct ScriptedInstance {
    instance_id: Uuid,
    agent_version_id: Uuid,
    started_at: chrono::DateTime<Utc>,
    session_ref: String,
    /// Cancelled by `stop`; ends a turn in progress.
    shutdown: CancellationToken,
    inner: Mutex<Inner>,
}

impl ScriptedInstance {
    fn finish_turn(&self, next: InstanceState) {
        let mut inner = self.inner.lock().unwrap();
        inner.turns_completed += 1;
        // A stop that arrived during the turn wins.
        if inner.state == InstanceState::Busy {
            inner.state = next;
        }
    }
}

#[async_trait::async_trait]
impl HarnessInstance for ScriptedInstance {
    fn instance_id(&self) -> Uuid {
        self.instance_id
    }

    fn agent_version_id(&self) -> Uuid {
        self.agent_version_id
    }

    async fn status(&self) -> InstanceStatus {
        let inner = self.inner.lock().unwrap();
        InstanceStatus {
            state: inner.state,
            session_ref: Some(self.session_ref.clone()),
            message: None,
            turns_completed: inner.turns_completed,
            started_at: self.started_at,
            checked_at: Utc::now(),
        }
    }

    async fn run_turn(&self, turn: TurnRequest) -> Result<ExecutionOutcome, HarnessError> {
        turn.ensure_matches(self.agent_version_id)?;
        {
            let mut inner = self.inner.lock().unwrap();
            if !inner.state.accepts_turn() {
                return Err(HarnessError::unavailable(format!(
                    "instance is {}",
                    inner.state.as_str()
                )));
            }
            inner.state = InstanceState::Busy;
        }
        if let Some(events) = &turn.events {
            let _ = events.send(HarnessEvent::started(&self.session_ref)).await;
        }
        if turn.input.task.contains("crash") {
            self.inner.lock().unwrap().state = InstanceState::Failed;
            return Err(HarnessError::unavailable("harness process exited"));
        }
        let work = if turn.input.task.contains("slow") {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(5)
        };
        let status = tokio::select! {
            _ = tokio::time::sleep(work) => ExecutionStatus::Succeeded,
            _ = turn.cancel.cancelled() => ExecutionStatus::Cancelled,
            _ = self.shutdown.cancelled() => ExecutionStatus::Cancelled,
            _ = turn.pause.deadline(Duration::from_secs(turn.timeout_seconds)) => ExecutionStatus::TimedOut,
        };
        self.finish_turn(InstanceState::Idle);
        Ok(ExecutionOutcome {
            status,
            output: Some(serde_json::json!({ "text": turn.input.task })),
            error: None,
            usage: Default::default(),
            session_ref: Some(self.session_ref.clone()),
        })
    }

    async fn stop(&self, _grace: Duration) -> InstanceStatus {
        self.shutdown.cancel();
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.state != InstanceState::Failed {
                inner.state = InstanceState::Stopped;
            }
        }
        self.status().await
    }
}
