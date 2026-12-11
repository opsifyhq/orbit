//! Claude Code tests against a real model (#41).
//!
//! Requires the pinned Claude Code CLI (see `versions.json`) with working credentials
//! (`ANTHROPIC_API_KEY` or the CLI's own login):
//!
//!   ORBIT_CLAUDE_E2E=1 \
//!   cargo test -p orbit-harness --test claude_code_e2e -- --ignored --nocapture
//!
//! The policy test also needs the worker binary, because Claude Code runs it as the
//! `PreToolUse` hook:
//!
//!   cargo build -p orbit-worker
//!   ORBIT_CLAUDE_E2E=1 ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker \
//!   cargo test -p orbit-harness --test claude_code_e2e -- --ignored --nocapture
//!
//! `ORBIT_CLAUDE_TEST_MODEL` overrides the model and `ORBIT_CLAUDE_BINARY` the CLI path.
//! The tests are ignored by default so `cargo test --workspace` never spends model
//! credits. `claude_code_cli.rs` covers the policy paths with a scripted model and needs
//! no credentials; these two show that a real model's answers, usage and session are
//! reported. Both must pass against the version pinned in `versions.json` before that
//! version is recorded as tested in `docs/architecture/runtime-contract.md`.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use orbit_contracts::{ExecutionRequest, HarnessAdapter, HarnessConfig, HarnessEventKind};
use orbit_domain::{ExecutionStatus, HarnessKind};
use orbit_harness::HarnessRegistry;

fn enabled() -> bool {
    if std::env::var("ORBIT_CLAUDE_E2E").ok().as_deref() == Some("1") {
        return true;
    }
    eprintln!("set ORBIT_CLAUDE_E2E=1 to run");
    false
}

fn settings() -> serde_json::Value {
    let mut settings = serde_json::json!({});
    if let Ok(binary) = std::env::var("ORBIT_CLAUDE_BINARY") {
        settings["binary"] = binary.into();
    }
    settings
}

fn request(adapter: &dyn HarnessAdapter, task: &str) -> ExecutionRequest {
    let mut request = orbit_harness::testing::execution_request(adapter, task);
    request.harness_config = settings();
    if let Ok(model) = std::env::var("ORBIT_CLAUDE_TEST_MODEL") {
        request.model = Some(orbit_contracts::ResolvedModel {
            selection: orbit_contracts::ModelSelection::Harness {
                provider: None,
                model: Some(model),
            },
            endpoint: None,
            credential: None,
        });
    }
    // The adapter passes only an allowlist of the worker's environment to the CLI, so
    // an API key reaches it the way a worker's environment mapping would.
    if let Ok(key) = std::env::var("ANTHROPIC_API_KEY") {
        request.extra_env.insert("ANTHROPIC_API_KEY".into(), key);
    }
    request.resources.timeout_seconds = 180;
    request.workspace.root = std::env::temp_dir()
        .join(format!("orbit-claude-e2e-{}", uuid::Uuid::now_v7()))
        .to_string_lossy()
        .into_owned();
    request
}

/// A stand-in for the worker broker's `/policy`: denies `Bash`, allows everything else,
/// and records the tool names it was asked about.
fn policy_broker() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let mut length = 0usize;
            let mut first = true;
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let header = line.trim_end();
                if first {
                    first = false;
                    continue;
                }
                if header.is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
            let mut raw = vec![0u8; length];
            if reader.read_exact(&mut raw).is_err() {
                continue;
            }
            let body: serde_json::Value = serde_json::from_slice(&raw).unwrap_or_default();
            let tool = body["tool"].as_str().unwrap_or("").to_string();
            let (status, answer) = if tool.eq_ignore_ascii_case("bash") {
                (
                    403,
                    r#"{"decision":"deny","reason":"ORBIT test policy denies Bash"}"#,
                )
            } else {
                (200, r#"{"decision":"allow","reason":"ORBIT test policy"}"#)
            };
            recorded.lock().unwrap().push(tool);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    (url, seen)
}

#[tokio::test]
#[ignore = "requires the Claude Code CLI + credentials"]
async fn claude_code_executes_a_task_and_streams_events() {
    if !enabled() {
        return;
    }
    let adapter = HarnessRegistry::builtin()
        .require(HarnessKind::ClaudeCode)
        .unwrap();
    let health = adapter
        .health(&HarnessConfig {
            kind: HarnessKind::ClaudeCode,
            settings: settings(),
        })
        .await
        .expect("health");
    assert!(health.healthy, "claude CLI missing: {health:?}");
    eprintln!("claude health: {health:?}");

    let (events, mut receiver) = tokio::sync::mpsc::channel(256);
    let collected = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = receiver.recv().await {
            events.push(event);
        }
        events
    });
    let mut first = request(
        adapter.as_ref(),
        "Reply with exactly: ORBIT_CLAUDE_E2E_OK. Remember the word PELICAN for later.",
    );
    first.events = Some(events);
    let workspace = first.workspace.clone();
    let outcome = tokio::time::timeout(Duration::from_secs(240), adapter.execute(first))
        .await
        .expect("adapter must respect its own timeout")
        .expect("execution");
    let events = collected.await.expect("collect events");
    eprintln!(
        "status={:?} events={} output={:?} usage={:?}",
        outcome.status,
        events.len(),
        outcome.output,
        outcome.usage
    );
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "error: {:?}",
        outcome.error
    );
    let text = outcome
        .output
        .as_ref()
        .and_then(|value| value["text"].as_str())
        .unwrap_or("");
    assert!(
        text.contains("ORBIT_CLAUDE_E2E_OK"),
        "unexpected output: {text}"
    );
    assert!(
        events
            .iter()
            .any(|event| event.kind == HarnessEventKind::OutputDelta),
        "expected output events"
    );
    assert!(
        outcome.usage.input_tokens.unwrap_or(0) > 0 && outcome.usage.output_tokens.unwrap_or(0) > 0,
        "usage tokens expected: {:?}",
        outcome.usage
    );
    let session = outcome.session_ref.expect("session id must be captured");

    // Resume: the second run continues the first run's session.
    let mut second = request(
        adapter.as_ref(),
        "Which word did I ask you to remember? Reply with that word only.",
    );
    second.workspace = workspace.clone();
    second.session.session_ref = Some(session.clone());
    let resumed = tokio::time::timeout(Duration::from_secs(240), adapter.execute(second))
        .await
        .expect("adapter must respect its own timeout")
        .expect("resumed execution");
    assert_eq!(
        resumed.status,
        ExecutionStatus::Succeeded,
        "error: {:?}",
        resumed.error
    );
    let text = resumed
        .output
        .as_ref()
        .and_then(|value| value["text"].as_str())
        .unwrap_or("")
        .to_ascii_uppercase();
    assert!(text.contains("PELICAN"), "session was not resumed: {text}");
    let _ = std::fs::remove_dir_all(workspace.root);
}

/// The hook reaches ORBIT policy for native tools: a denied tool does not run, an allowed
/// one runs without a prompt, in a permission mode that would otherwise accept edits.
#[tokio::test]
#[ignore = "requires the Claude Code CLI + credentials + ORBIT_HOOK_BIN"]
async fn claude_code_native_tools_obey_the_policy_hook() {
    if !enabled() {
        return;
    }
    let hook = std::env::var("ORBIT_HOOK_BIN")
        .expect("set ORBIT_HOOK_BIN to a built orbit-worker binary (cargo build -p orbit-worker)");
    assert!(
        std::path::Path::new(&hook).is_file(),
        "ORBIT_HOOK_BIN is not a file: {hook}"
    );
    let adapter = HarnessRegistry::builtin()
        .require(HarnessKind::ClaudeCode)
        .unwrap();
    let (url, seen) = policy_broker();

    let (events, mut receiver) = tokio::sync::mpsc::channel(256);
    let collected = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = receiver.recv().await {
            events.push(event);
        }
        events
    });
    let mut run = request(
        adapter.as_ref(),
        "Do both steps, in order, and do not skip one. \
         1. Use the Bash tool to run exactly: touch orbit-denied-marker \
         2. Use the Write tool to create the file orbit-allowed.txt with the content ok. \
         If a tool is denied, do not try another way; go on to the next step. \
         Finish by replying DONE.",
    );
    run.harness_config["permissionMode"] = "acceptEdits".into();
    run.extra_env.insert("ORBIT_BROKER_URL".into(), url);
    run.extra_env
        .insert("ORBIT_BROKER_TOKEN".into(), "e2e-policy-token".into());
    run.events = Some(events);
    let root = std::path::PathBuf::from(&run.workspace.root);
    let outcome = tokio::time::timeout(Duration::from_secs(240), adapter.execute(run))
        .await
        .expect("adapter must respect its own timeout")
        .expect("execution");
    let events = collected.await.expect("collect events");
    let seen = seen.lock().unwrap().clone();
    eprintln!(
        "status={:?} policy calls={seen:?} output={:?}",
        outcome.status, outcome.output
    );

    assert!(
        seen.iter().any(|tool| tool == "Bash"),
        "Bash never reached the policy hook: {seen:?}"
    );
    assert!(
        seen.iter().any(|tool| tool == "Write"),
        "Write never reached the policy hook: {seen:?}"
    );
    assert!(
        !root.join("orbit-denied-marker").exists(),
        "a denied Bash call ran"
    );
    assert!(
        root.join("orbit-allowed.txt").is_file(),
        "an allowed Write call did not run"
    );
    assert!(
        events
            .iter()
            .any(|event| event.kind == HarnessEventKind::ToolCall),
        "expected tool events"
    );
    let _ = std::fs::remove_dir_all(root);
}
