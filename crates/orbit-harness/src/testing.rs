//! Shared contract test harness.
//!
//! `tests/contracts.rs` runs [`assert_adapter_contract`] for every registered adapter that
//! is not planned. It runs and cancels the mock only: what an adapter does with the program
//! it starts (exit codes, cancel, timeout) is tested with stubs in
//! `tests/process_supervision.rs`.

pub mod anthropic;

use std::sync::Arc;
use std::time::Duration;

use orbit_contracts::{
    ExecutionRequest, HarnessAdapter, HarnessConfig, HarnessErrorKind, InputProvenance,
    InstructionsBlock,
};
use orbit_domain::{AutonomyLevel, ExecutionMode, ExecutionStatus, HarnessKind, ResourceLimits};

pub fn execution_request(_adapter: &dyn HarnessAdapter, task: &str) -> ExecutionRequest {
    let (events, _receiver) = tokio::sync::mpsc::channel(64);
    ExecutionRequest {
        execution_id: uuid::Uuid::now_v7(),
        agent_id: uuid::Uuid::now_v7(),
        agent_version_id: uuid::Uuid::now_v7(),
        agent_name: "contract-test".into(),
        instructions: InstructionsBlock {
            system: "You are a contract test agent.".into(),
            constraints: vec![],
        },
        input: orbit_contracts::ExecutionInput {
            task: task.into(),
            payload: serde_json::json!({}),
            provenance: InputProvenance::manual("contract-test"),
        },
        model: None,
        subagent_models: Vec::new(),
        grants: vec![],
        autonomy: AutonomyLevel::RECOMMEND,
        resources: ResourceLimits {
            timeout_seconds: 10,
            ..Default::default()
        },
        harness_config: serde_json::json!({}),
        extra_env: Default::default(),
        session: orbit_contracts::SessionRequest {
            session_ref: None,
            mode: ExecutionMode::OnDemand,
        },
        workspace: Default::default(),
        events: Some(events),
        cancel: tokio_util::sync::CancellationToken::new(),
        pause: Default::default(),
    }
}

/// Verify the descriptor, the default settings and the health check of an adapter, and for
/// the mock also that it runs, streams and cancels.
pub async fn assert_adapter_contract(adapter: Arc<dyn HarnessAdapter>) {
    let descriptor = adapter.descriptor();
    assert_eq!(descriptor.kind, adapter.kind(), "descriptor kind mismatch");
    assert!(!descriptor.name.is_empty());
    assert!(
        !descriptor.capabilities.execution_modes.is_empty(),
        "adapter must advertise an execution mode"
    );
    if descriptor.capabilities.supports_cancel {
        assert!(
            descriptor.capabilities.supports_streaming,
            "cancellation should be observable via streaming events"
        );
    }

    let config = HarnessConfig {
        kind: adapter.kind(),
        settings: serde_json::json!({}),
    };
    let report = adapter.validate_config(&config).await;
    assert!(
        report.is_valid(),
        "an adapter must work without settings: {:?}",
        report.issues
    );

    let health = adapter.health(&config).await;
    assert!(
        health.is_ok(),
        "health check must not fail at the transport level for built-in adapters"
    );

    if adapter.kind() == HarnessKind::Mock {
        // Streaming, success and cancellation are actually asserted for the mock harness.
        let request = execution_request(adapter.as_ref(), "summarize this contract test");
        let (sender, mut receiver) = tokio::sync::mpsc::channel(64);
        let mut request = request;
        request.events = Some(sender);
        let outcome = adapter
            .execute(request)
            .await
            .expect("mock execution succeeds");
        assert_eq!(outcome.status, ExecutionStatus::Succeeded);
        assert!(outcome.output.is_some());
        let mut events = 0;
        while let Ok(Some(_)) =
            tokio::time::timeout(Duration::from_millis(10), receiver.recv()).await
        {
            events += 1;
        }
        assert!(
            events >= 2,
            "adapter should stream at least start + output events"
        );

        // Cancellation
        let mut request = execution_request(adapter.as_ref(), "slow task");
        let (sender, _receiver) = tokio::sync::mpsc::channel(64);
        request.events = Some(sender);
        let cancel = request.cancel.clone();
        let handle = tokio::spawn(async move { adapter.execute(request).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("cancellation must complete promptly")
            .expect("task join")
            .expect("cancellation is an outcome, not a transport error");
        assert_eq!(outcome.status, ExecutionStatus::Cancelled);
    }
}

/// Verify that an unimplemented adapter fails closed with `Unsupported`.
pub async fn assert_fails_closed(adapter: Arc<dyn HarnessAdapter>) {
    let request = execution_request(adapter.as_ref(), "anything");
    let error = adapter
        .execute(request)
        .await
        .expect_err("must not execute");
    assert!(
        matches!(
            error.kind,
            HarnessErrorKind::Unsupported
                | HarnessErrorKind::Unavailable
                | HarnessErrorKind::InvalidConfig
        ),
        "unexpected error kind: {error:?}"
    );
}

pub fn instance_request(session_ref: Option<String>) -> orbit_contracts::InstanceRequest {
    orbit_contracts::InstanceRequest {
        instance_id: uuid::Uuid::now_v7(),
        agent_id: uuid::Uuid::now_v7(),
        agent_version_id: uuid::Uuid::now_v7(),
        agent_name: "contract-test".into(),
        instructions: InstructionsBlock {
            system: "You are a contract test agent.".into(),
            constraints: vec![],
        },
        model: None,
        subagent_models: Vec::new(),
        grants: vec![],
        autonomy: AutonomyLevel::RECOMMEND,
        resources: ResourceLimits::default(),
        harness_config: serde_json::json!({}),
        extra_env: Default::default(),
        session_ref,
        workspace: Default::default(),
        events: None,
    }
}

pub fn turn_request(agent_version_id: uuid::Uuid, task: &str) -> orbit_contracts::TurnRequest {
    orbit_contracts::TurnRequest {
        execution_id: uuid::Uuid::now_v7(),
        agent_version_id,
        input: orbit_contracts::ExecutionInput {
            task: task.into(),
            payload: serde_json::json!({}),
            provenance: InputProvenance::manual("contract-test"),
        },
        timeout_seconds: 10,
        events: None,
        cancel: tokio_util::sync::CancellationToken::new(),
        pause: Default::default(),
    }
}

/// An adapter that does not implement instances must refuse to start one.
pub async fn assert_instances_fail_closed(adapter: Arc<dyn HarnessAdapter>) {
    let error = adapter
        .start_instance(instance_request(None))
        .await
        .expect_err("an on-demand harness must not start an instance");
    assert_eq!(error.kind, HarnessErrorKind::Unsupported);
}

/// Verify the [`orbit_contracts::HarnessInstance`] rules for an adapter that offers
/// long-running mode. `slow_task` is a task the harness under test needs at least a
/// second for with `harness_config`; the checks for overlapping turns and cancellation
/// run against it.
pub async fn assert_instance_contract(
    adapter: Arc<dyn HarnessAdapter>,
    harness_config: serde_json::Value,
    slow_task: &str,
) {
    assert_instance_contract_with(
        adapter,
        |session_ref| {
            let mut request = instance_request(session_ref);
            request.harness_config = harness_config.clone();
            request
        },
        slow_task,
    )
    .await;
}

/// [`assert_instance_contract`] for an adapter whose instance needs more than a harness
/// configuration: `build` makes every instance request (a real harness needs a
/// workspace and a model). It gets the session to continue, and must return requests
/// that differ only in that and in their ids.
pub async fn assert_instance_contract_with(
    adapter: Arc<dyn HarnessAdapter>,
    build: impl Fn(Option<String>) -> orbit_contracts::InstanceRequest,
    slow_task: &str,
) {
    use orbit_contracts::InstanceState;

    adapter
        .capabilities()
        .require_mode(ExecutionMode::LongRunning)
        .expect("adapter must advertise long-running mode with instance support");

    let request = build(None);
    let (instance_id, version) = (request.instance_id, request.agent_version_id);
    let instance: Arc<dyn orbit_contracts::HarnessInstance> = Arc::from(
        adapter
            .start_instance(request)
            .await
            .expect("instance starts"),
    );
    assert_eq!(instance.instance_id(), instance_id);
    assert_eq!(instance.agent_version_id(), version);
    let status = instance.status().await;
    assert!(
        status.state.accepts_turn(),
        "a started instance takes a turn, got {:?}",
        status.state
    );
    assert_eq!(status.turns_completed, 0);

    // Several turns on one live instance, with turn events on the turn's own channel.
    for task in ["first turn", "second turn"] {
        let mut turn = turn_request(version, task);
        let (sender, mut receiver) = tokio::sync::mpsc::channel(64);
        turn.events = Some(sender);
        let outcome = instance.run_turn(turn).await.expect("turn has an outcome");
        assert_eq!(outcome.status, ExecutionStatus::Succeeded);
        assert!(
            receiver.try_recv().is_ok(),
            "a turn streams at least one event"
        );
    }
    let status = instance.status().await;
    assert_eq!(status.turns_completed, 2);
    assert!(status.state.accepts_turn());
    let session = status.session_ref.clone();
    if adapter.capabilities().supports_sessions {
        assert!(
            session.is_some(),
            "the instance reports the session it holds"
        );
    }

    // A turn for another agent version is refused and leaves the instance usable.
    let error = instance
        .run_turn(turn_request(uuid::Uuid::now_v7(), "stale"))
        .await
        .expect_err("foreign agent version is refused");
    assert_eq!(error.kind, HarnessErrorKind::InvalidConfig);

    // One turn at a time: the overlapping turn is turned away, the first one finishes.
    let slow = turn_request(version, slow_task);
    let first = {
        let instance = instance.clone();
        tokio::spawn(async move { instance.run_turn(slow).await })
    };
    wait_for_state(instance.as_ref(), InstanceState::Busy).await;
    let error = instance
        .run_turn(turn_request(version, "overlapping"))
        .await
        .expect_err("a second turn must not run alongside the first");
    assert_eq!(error.kind, HarnessErrorKind::Unavailable);
    assert!(error.retryable, "the owner may retry once the turn ends");
    let outcome = first.await.expect("task join").expect("first turn outcome");
    assert_eq!(outcome.status, ExecutionStatus::Succeeded);

    // Cancelling a turn is an outcome and does not end the instance.
    let slow = turn_request(version, slow_task);
    let cancel = slow.cancel.clone();
    let running = {
        let instance = instance.clone();
        tokio::spawn(async move { instance.run_turn(slow).await })
    };
    wait_for_state(instance.as_ref(), InstanceState::Busy).await;
    cancel.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("cancellation completes promptly")
        .expect("task join")
        .expect("cancellation is an outcome, not a transport error");
    assert_eq!(outcome.status, ExecutionStatus::Cancelled);
    assert!(
        instance.status().await.state.accepts_turn(),
        "the instance survives a cancelled turn"
    );
    let outcome = instance
        .run_turn(turn_request(version, "after cancel"))
        .await
        .expect("turn after a cancelled one");
    assert_eq!(outcome.status, ExecutionStatus::Succeeded);

    // Stop is bounded, final and idempotent; it also ends a turn in progress.
    let slow = turn_request(version, slow_task);
    let running = {
        let instance = instance.clone();
        tokio::spawn(async move { instance.run_turn(slow).await })
    };
    wait_for_state(instance.as_ref(), InstanceState::Busy).await;
    let grace = Duration::from_millis(200);
    let stopped = tokio::time::timeout(Duration::from_secs(5), instance.stop(grace))
        .await
        .expect("stop returns within its grace period plus cleanup");
    assert_eq!(stopped.state, InstanceState::Stopped);
    assert_eq!(
        stopped.session_ref, session,
        "stop keeps the session reference"
    );
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("a turn in progress ends when the instance stops")
        .expect("task join")
        .ok();
    assert_eq!(instance.stop(grace).await.state, InstanceState::Stopped);
    let error = instance
        .run_turn(turn_request(version, "after stop"))
        .await
        .expect_err("a stopped instance takes no turn");
    assert_eq!(error.kind, HarnessErrorKind::Unavailable);

    // A replacement instance continues the session where the harness can resume.
    if adapter.capabilities().supports_resume {
        let replacement = adapter
            .start_instance(build(session.clone()))
            .await
            .expect("replacement instance starts");
        assert_eq!(replacement.status().await.session_ref, session);
        replacement.stop(grace).await;
    }
}

async fn wait_for_state(
    instance: &dyn orbit_contracts::HarnessInstance,
    wanted: orbit_contracts::InstanceState,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while instance.status().await.state != wanted {
        assert!(
            std::time::Instant::now() < deadline,
            "instance did not become {}",
            wanted.as_str()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
