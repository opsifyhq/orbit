use std::sync::Arc;

use orbit_domain::{HarnessKind, ImplementationStatus};
use orbit_harness::registry::HarnessRegistry;
use orbit_harness::testing::{
    assert_adapter_contract, assert_fails_closed, assert_instances_fail_closed,
};

#[tokio::test]
async fn every_adapter_satisfies_the_contract() {
    let registry = HarnessRegistry::builtin();
    let mut checked = Vec::new();
    for kind in registry.kinds() {
        let adapter = registry.require(kind).unwrap();
        if adapter.descriptor().implementation_status != ImplementationStatus::Planned {
            assert_adapter_contract(adapter).await;
            checked.push(kind);
        }
    }
    assert!(checked.contains(&HarnessKind::Mock), "{checked:?}");
}

#[tokio::test]
async fn unimplemented_adapters_fail_closed() {
    let registry = HarnessRegistry::builtin();
    let adapter = registry.require(HarnessKind::Generic).unwrap();
    assert_fails_closed(adapter).await;
}

/// Harnesses without long-running mode must neither advertise it nor start an instance.
#[tokio::test]
async fn on_demand_adapters_refuse_instances() {
    let registry = HarnessRegistry::builtin();
    for kind in [HarnessKind::Generic, HarnessKind::ClaudeCode] {
        let adapter = registry.require(kind).unwrap();
        let capabilities = adapter.descriptor().capabilities;
        assert!(
            !capabilities.supports_instances,
            "{kind} advertises instances"
        );
        assert!(
            !capabilities
                .execution_modes
                .contains(&orbit_domain::ExecutionMode::LongRunning),
            "{kind} advertises long-running mode"
        );
        assert_instances_fail_closed(adapter).await;
    }
}

#[tokio::test]
async fn claude_code_adapter_satisfies_contract_and_rejects_bypass() {
    let registry = HarnessRegistry::builtin();
    let adapter = registry.require(HarnessKind::ClaudeCode).unwrap();
    assert_adapter_contract(adapter.clone()).await;
    let descriptor = adapter.descriptor();
    assert_eq!(descriptor.implementation_status.as_str(), "available");
    assert!(!descriptor.capabilities.supports_platform_providers);
    let report = adapter
        .validate_config(&orbit_contracts::HarnessConfig {
            kind: HarnessKind::ClaudeCode,
            settings: serde_json::json!({ "permissionMode": "bypassPermissions" }),
        })
        .await;
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.path == "permissionMode"),
        "{:?}",
        report.issues
    );
}

/// Write an executable script without this process ever holding it open for writing.
///
/// A file this process has open for writing is inherited by every child another test
/// forks until that child execs, and exec of the file fails with ETXTBSY ("Text file
/// busy") meanwhile. A short-lived `sh` writes the script instead: forks here never see
/// that descriptor, and it is closed once `sh` has exited.
#[cfg(unix)]
fn write_executable(path: &std::path::Path, contents: &str) {
    use std::io::Write;
    let mut writer = std::process::Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
    assert!(
        writer.wait().unwrap().success(),
        "writing {}",
        path.display()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn claude_code_adapter_runs_a_headless_stream() {
    let dir = std::env::temp_dir().join(format!("orbit-claude-cli-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let binary = dir.join("claude");
    let script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "2.1.337 (Claude Code)"; exit 0; fi
printf '%s
' '{"type":"system","subtype":"init","session_id":"sess-1"}'
printf '%s
' '{"type":"assistant","session_id":"sess-1","message":{"content":[{"type":"text","text":"hello"}]}}'
printf '%s
' '{"type":"result","subtype":"success","result":"done","session_id":"sess-1","usage":{"input_tokens":3,"output_tokens":2}}'
"#;
    write_executable(&binary, script);

    let registry = HarnessRegistry::builtin();
    let adapter = registry.require(HarnessKind::ClaudeCode).unwrap();
    let mut request = orbit_harness::testing::execution_request(adapter.as_ref(), "say hello");
    request.harness_config = serde_json::json!({ "binary": binary });
    request.workspace.root = dir.join("workspace").to_string_lossy().into_owned();
    let outcome = adapter.execute(request).await.expect("headless run");
    assert_eq!(outcome.status, orbit_domain::ExecutionStatus::Succeeded);
    assert_eq!(outcome.output.unwrap()["text"], "done");
    assert_eq!(outcome.session_ref.as_deref(), Some("sess-1"));
    assert_eq!(outcome.usage.input_tokens, Some(3));
    assert_eq!(outcome.usage.output_tokens, Some(2));
    let _ = std::fs::remove_dir_all(dir);
}

/// Every block of a stream message is an event: a message with text and two tool calls
/// reports the text and both calls, and a message with two tool results reports both,
/// each with the id of its call.
#[cfg(unix)]
#[tokio::test]
async fn claude_code_reports_every_block_of_a_message() {
    use orbit_contracts::HarnessEventKind;

    let dir = std::env::temp_dir().join(format!("orbit-claude-blocks-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let binary = dir.join("claude");
    let script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "2.1.337 (Claude Code)"; exit 0; fi
printf '%s
' '{"type":"assistant","session_id":"sess-1","message":{"content":[{"type":"text","text":"Reading both"},{"type":"tool_use","id":"tu-1","name":"Read","input":{"file_path":"a"}},{"type":"tool_use","id":"tu-2","name":"Grep","input":{"pattern":"b"}}]}}'
printf '%s
' '{"type":"user","session_id":"sess-1","message":{"content":[{"type":"tool_result","tool_use_id":"tu-1","content":"first"},{"type":"tool_result","tool_use_id":"tu-2","content":"second"}]}}'
printf '%s
' '{"type":"result","subtype":"success","result":"done","session_id":"sess-1"}'
"#;
    write_executable(&binary, script);

    let registry = HarnessRegistry::builtin();
    let adapter = registry.require(HarnessKind::ClaudeCode).unwrap();
    let mut request = orbit_harness::testing::execution_request(adapter.as_ref(), "read");
    request.harness_config = serde_json::json!({ "binary": binary });
    request.workspace.root = dir.join("workspace").to_string_lossy().into_owned();
    let (events, mut receiver) = tokio::sync::mpsc::channel(64);
    request.events = Some(events);
    let outcome = adapter.execute(request).await.expect("headless run");
    assert_eq!(outcome.status, orbit_domain::ExecutionStatus::Succeeded);
    let mut seen = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        seen.push(event);
    }
    assert!(seen.iter().any(
        |event| event.kind == HarnessEventKind::OutputDelta && event.message == "Reading both"
    ));
    let requested: Vec<&str> = seen
        .iter()
        .filter(|event| event.kind == HarnessEventKind::ToolCall)
        .map(|event| &event.data)
        .filter(|data| data["status"] == "requested")
        .filter_map(|data| data["tool"].as_str())
        .collect();
    assert_eq!(requested, ["Read", "Grep"]);
    let completed: Vec<(&str, &str)> = seen
        .iter()
        .map(|event| &event.data)
        .filter(|data| data["status"] == "completed")
        .filter_map(|data| Some((data["toolUseId"].as_str()?, data["output"].as_str()?)))
        .collect();
    assert_eq!(completed, [("tu-1", "first"), ("tu-2", "second")]);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn registry_exposes_all_harness_families() {
    let registry = HarnessRegistry::builtin();
    let kinds = registry.kinds();
    for kind in HarnessKind::ALL {
        assert!(kinds.contains(&kind), "missing harness {kind}");
    }
    let descriptors = registry.descriptors();
    assert_eq!(descriptors.len(), HarnessKind::ALL.len());
    let opencode = descriptors
        .iter()
        .find(|d| d.kind == HarnessKind::OpenCode)
        .expect("opencode descriptor");
    assert!(opencode.capabilities.harness_managed_providers);
    assert_eq!(
        opencode.implementation_status.as_str(),
        "available",
        "OpenCode execution is covered by tests/opencode_e2e.rs against v2.3.0"
    );
}

#[tokio::test]
async fn opencode_preflight_reports_unavailable_binary() {
    let registry = HarnessRegistry::builtin();
    let adapter: Arc<dyn orbit_harness::HarnessAdapter> =
        registry.require(HarnessKind::OpenCode).unwrap();
    let health = adapter
        .health(&orbit_contracts::HarnessConfig {
            kind: HarnessKind::OpenCode,
            settings: serde_json::json!({ "binary": "definitely-not-installed-opencode" }),
        })
        .await
        .expect("health returns degraded rather than failing");
    assert!(!health.healthy);
}

/// `stepDelayMs` sets the pause before each of the mock's three steps.
#[tokio::test]
async fn the_mock_waits_step_delay_ms_between_steps() {
    let registry = HarnessRegistry::builtin();
    let adapter = registry.require(HarnessKind::Mock).unwrap();
    let mut elapsed = Vec::new();
    for delay in [0, 300] {
        let mut request = orbit_harness::testing::execution_request(adapter.as_ref(), "hello");
        request.harness_config = serde_json::json!({ "stepDelayMs": delay });
        let started = std::time::Instant::now();
        let outcome = adapter.execute(request).await.unwrap();
        assert_eq!(outcome.status, orbit_domain::ExecutionStatus::Succeeded);
        elapsed.push(started.elapsed());
    }
    assert!(
        elapsed[1] >= std::time::Duration::from_millis(900),
        "{elapsed:?}"
    );
    assert!(
        elapsed[0] < std::time::Duration::from_millis(600),
        "{elapsed:?}"
    );
}

/// A continuous runtime resumes from the session of its previous run, so a run that
/// is cancelled must still say which session it started.
#[tokio::test]
async fn cancelled_mock_run_keeps_its_session() {
    let registry = HarnessRegistry::builtin();
    let adapter = registry.require(HarnessKind::Mock).unwrap();
    let mut request = orbit_harness::testing::execution_request(adapter.as_ref(), "slow task");
    // Long enough that the cancel below always lands mid-run.
    request.harness_config = serde_json::json!({ "stepDelayMs": 2000 });
    let cancel = request.cancel.clone();
    let (events, mut received) = tokio::sync::mpsc::channel(64);
    request.events = Some(events);

    let run = tokio::spawn(async move { adapter.execute(request).await });
    // The first event is `started`: the session exists from here on.
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), received.recv())
        .await
        .expect("the mock reports that it started")
        .expect("an event");
    cancel.cancel();
    let outcome = run.await.unwrap().unwrap();

    assert_eq!(outcome.status, orbit_domain::ExecutionStatus::Cancelled);
    let session = outcome
        .session_ref
        .expect("a cancelled run keeps its session");
    assert!(
        serde_json::to_string(&first).unwrap().contains(&session),
        "the outcome names the session the run announced"
    );
}
