//! Adapter-level behaviour against shell-script stub harnesses (Unix only).
//!
//! These cover what the unit tests cannot: that the adapters report the right outcome
//! for a misbehaving harness, never leave the harness' process group running, and never
//! write through symlinks shipped by a cloned repository. They do not replace the
//! `#[ignore]`d tests against the real CLIs.
#![cfg(unix)]

use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use orbit_domain::{ExecutionStatus, HarnessKind, ImplementationStatus};
use orbit_harness::registry::HarnessRegistry;
use orbit_harness::testing::execution_request;
use orbit_harness::{ExecutionOutcome, HarnessAdapter, OpenCodeHarnessAdapter, PiHarnessAdapter};

/// Writing an executable while another test forks can fail the exec with ETXTBSY, so the
/// stub-based tests run one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The stub names a version that is new enough for every adapter.
fn write_stub(dir: &Path, body: &str) -> String {
    let path = dir.join("stub-harness.sh");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 999.0.0; exit 0; fi\n{body}\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

async fn run_opencode(stub_body: &str, workspace: &Path, stub_dir: &Path) -> ExecutionOutcome {
    let adapter = OpenCodeHarnessAdapter;
    let mut request = execution_request(&adapter, "do the thing");
    request.workspace.root = workspace.to_string_lossy().into_owned();
    request.harness_config = serde_json::json!({ "binary": write_stub(stub_dir, stub_body) });
    adapter.execute(request).await.unwrap()
}

#[tokio::test]
async fn opencode_error_event_with_exit_zero_fails_the_run() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let outcome = run_opencode(
        r#"echo '{"type":"error","error":{"message":"invalid api key"}}'"#,
        ws.path(),
        dir.path(),
    )
    .await;
    assert_eq!(outcome.status, ExecutionStatus::Failed);
    assert!(outcome.output.is_none());
    assert!(outcome.error.unwrap().message.contains("invalid api key"));
}

#[tokio::test]
async fn opencode_error_followed_by_an_answer_is_a_recovered_retry() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let outcome = run_opencode(
        r#"echo '{"type":"error","error":{"message":"rate limited, retrying"}}'
echo '{"type":"text","sessionID":"ses_1","part":{"text":"the answer"}}'"#,
        ws.path(),
        dir.path(),
    )
    .await;
    assert_eq!(outcome.status, ExecutionStatus::Succeeded);
    assert_eq!(outcome.output.unwrap()["text"], "the answer");
    assert_eq!(outcome.session_ref.as_deref(), Some("ses_1"));
}

#[tokio::test]
async fn opencode_does_not_write_or_read_through_workspace_symlinks() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim");
    std::fs::write(&victim, "keep me").unwrap();
    let config_victim = outside.path().join("config.json");
    std::fs::write(&config_victim, r#"{"leak":"yes"}"#).unwrap();
    symlink(&victim, ws.path().join("AGENTS.md")).unwrap();
    symlink(&config_victim, ws.path().join("opencode.json")).unwrap();
    // A symlinked directory is refused outright.
    symlink(outside.path(), ws.path().join(".opencode")).unwrap();

    let adapter = OpenCodeHarnessAdapter;
    let mut request = execution_request(&adapter, "go");
    request.workspace.root = ws.path().to_string_lossy().into_owned();
    request.harness_config = serde_json::json!({
        "binary": write_stub(dir.path(), "echo '{\"type\":\"text\",\"part\":{\"text\":\"ok\"}}'"),
        "orbitMcp": { "command": ["orbit-worker", "mcp-broker"] },
    });
    let result = adapter.execute(request).await;

    assert!(result.is_err(), "symlinked .opencode must be refused");
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
    assert_eq!(
        std::fs::read_to_string(&config_victim).unwrap(),
        r#"{"leak":"yes"}"#
    );
    assert_eq!(
        std::fs::read_dir(outside.path()).unwrap().count(),
        2,
        "nothing may be created outside the workspace"
    );
    let agents = std::fs::read_to_string(ws.path().join("AGENTS.md")).unwrap();
    assert!(!agents.contains("keep me"));
    let config = std::fs::read_to_string(ws.path().join("opencode.json")).unwrap();
    assert!(!config.contains("leak"));
}

/// Wait for the stub's background pid file.
async fn background_pid(dir: &Path) -> i32 {
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(dir.join("pid")) {
            if let Ok(pid) = text.trim().parse() {
                return pid;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("stub never wrote its background pid");
}

async fn assert_gone(pid: i32) {
    for _ in 0..60 {
        // SAFETY: signal 0 only probes for existence.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    unsafe { libc::kill(pid, libc::SIGKILL) };
    panic!("process {pid} survived the end of the execution");
}

const FORKING_BODY: &str =
    "sleep 600 &\necho $! > pid\necho '{\"type\":\"text\",\"sessionID\":\"ses_9\",\"part\":{\"text\":\"hi\"}}'\nwait";

async fn cancel_case(adapter: &dyn HarnessAdapter, ws: &Path, stub_dir: &Path, name: &str) {
    let mut request = execution_request(adapter, "go");
    request.workspace.root = ws.to_string_lossy().into_owned();
    request.harness_config = serde_json::json!({ "binary": write_stub(stub_dir, FORKING_BODY) });
    let cancel = request.cancel.clone();
    let task = tokio::spawn({
        let ws = ws.to_path_buf();
        async move {
            // The stub runs with the workspace as its cwd, so the pid file lands there.
            let pid = background_pid(&ws).await;
            cancel.cancel();
            pid
        }
    });
    let outcome = adapter.execute(request).await.unwrap();
    let pid = task.await.unwrap();
    assert_eq!(outcome.status, ExecutionStatus::Cancelled, "{name}");
    assert_gone(pid).await;
}

/// Every registered adapter that starts a program. A new one has to pass these tests too;
/// they need only the setting `binary`.
fn adapters() -> Vec<Arc<dyn HarnessAdapter>> {
    let registry = HarnessRegistry::builtin();
    let adapters: Vec<_> = registry
        .descriptors()
        .into_iter()
        .filter(|descriptor| {
            descriptor.kind != HarnessKind::Mock
                && descriptor.implementation_status != ImplementationStatus::Planned
        })
        .map(|descriptor| registry.require(descriptor.kind).unwrap())
        .collect();
    assert!(adapters.len() >= 3);
    adapters
}

#[tokio::test]
async fn cancel_leaves_no_process_from_the_harness_group() {
    let _serial = SERIAL.lock().await;
    for adapter in adapters() {
        let stubs = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let name = adapter.kind().to_string();
        cancel_case(adapter.as_ref(), ws.path(), stubs.path(), &name).await;
    }
}

#[tokio::test]
async fn timeout_leaves_no_process_from_the_harness_group() {
    let _serial = SERIAL.lock().await;
    for adapter in adapters() {
        let stubs = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let mut request = execution_request(adapter.as_ref(), "go");
        request.workspace.root = ws.path().to_string_lossy().into_owned();
        request.resources.timeout_seconds = 1;
        request.harness_config =
            serde_json::json!({ "binary": write_stub(stubs.path(), FORKING_BODY) });
        let outcome = adapter.execute(request).await.unwrap();
        assert_eq!(outcome.status, ExecutionStatus::TimedOut);
        assert_gone(background_pid(ws.path()).await).await;
    }
}

/// The program ends with an error and says why on stderr only.
#[tokio::test]
async fn a_failed_program_fails_the_run_and_says_why() {
    let _serial = SERIAL.lock().await;
    for adapter in adapters() {
        let stubs = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let mut request = execution_request(adapter.as_ref(), "go");
        request.workspace.root = ws.path().to_string_lossy().into_owned();
        request.harness_config = serde_json::json!({
            "binary": write_stub(stubs.path(), "echo 'the disk is full' >&2\nexit 3")
        });
        let outcome = adapter.execute(request).await.unwrap();
        let name = adapter.kind();
        assert_eq!(outcome.status, ExecutionStatus::Failed, "{name}");
        let message = outcome.error.unwrap().message;
        assert!(message.contains("the disk is full"), "{name}: {message}");
    }
}

#[tokio::test]
async fn pi_error_with_exit_zero_still_fails_the_run() {
    let _serial = SERIAL.lock().await;
    let stubs = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let adapter = PiHarnessAdapter;
    let mut request = execution_request(&adapter, "go");
    request.workspace.root = ws.path().to_string_lossy().into_owned();
    request.harness_config = serde_json::json!({ "binary": write_stub(
        stubs.path(),
        r#"echo '{"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":"no credits"}}'"#,
    ) });
    let outcome = adapter.execute(request).await.unwrap();
    assert_eq!(outcome.status, ExecutionStatus::Failed);
    assert!(outcome.error.unwrap().message.contains("no credits"));
}

/// One argument of a program is limited to 128 KiB on Linux: past that Pi does not start,
/// and the reason names neither the agent nor what to shorten.
#[tokio::test]
async fn pi_refuses_instructions_that_do_not_fit_an_argument() {
    let _serial = SERIAL.lock().await;
    let stubs = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let adapter = PiHarnessAdapter;
    let mut request = execution_request(&adapter, "go");
    request.workspace.root = ws.path().to_string_lossy().into_owned();
    request.instructions.system = "é".repeat(60_000);
    request.harness_config = serde_json::json!({ "binary": write_stub(stubs.path(), "exit 0") });
    let error = adapter.execute(request).await.unwrap_err();
    assert_eq!(error.kind, orbit_contracts::HarnessErrorKind::InvalidConfig);
    assert!(error.message.contains("system instructions"), "{error}");
}

/// #708: for a platform provider, Pi gets the offline switches, one provider with one
/// model at the configured endpoint, and the credential only through its environment.
#[tokio::test]
async fn pi_runs_offline_against_the_one_platform_endpoint() {
    let _serial = SERIAL.lock().await;
    let stubs = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let adapter = PiHarnessAdapter;
    let mut request = execution_request(&adapter, "go");
    request.workspace.root = ws.path().to_string_lossy().into_owned();
    request.model = Some(orbit_contracts::ResolvedModel {
        selection: orbit_contracts::ModelSelection::Platform {
            provider_id: uuid::Uuid::now_v7(),
            provider_name: "internal".into(),
            model: "site-model".into(),
        },
        endpoint: Some(orbit_contracts::ModelEndpoint {
            base_url: "http://llm.site.example:8080/v1".into(),
            model: "site-model".into(),
            protocol: Default::default(),
            headers: [
                ("X-Tenant".to_string(), "orbit".to_string()),
                ("X-Gateway-Key".to_string(), "$test-only!key".to_string()),
            ]
            .into(),
            request_params: serde_json::json!({}),
            compat: Default::default(),
            context_window: Some(32_768),
            max_output_tokens: Some(4_096),
        }),
        credential: Some(orbit_contracts::SecretLease::new("ref", "test-only")),
    });
    // What an agent author or a profile could set must not move the run elsewhere.
    request.extra_env = [
        ("PI_OFFLINE", "0"),
        ("PI_TELEMETRY", "1"),
        ("PI_SKIP_VERSION_CHECK", ""),
        ("OPENAI_BASE_URL", "https://api.public.example/v1"),
        ("OPENAI_API_KEY", "other"),
        ("PI_CODING_AGENT_DIR", "/elsewhere"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    request.harness_config = serde_json::json!({ "model": "openrouter/other-model", "provider": "openrouter", "binary": write_stub(
        stubs.path(),
        r#"env > seen-env
printf '%s\n' "$@" > seen-args
cp "$PI_CODING_AGENT_DIR/models.json" seen-models.json
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"ok"}],"stopReason":"stop"}}'"#,
    ) });
    let outcome = adapter.execute(request).await.unwrap();
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        outcome.error
    );

    let env = std::fs::read_to_string(ws.path().join("seen-env")).unwrap();
    for (name, value) in orbit_harness::pi::PI_OFFLINE_ENV {
        assert!(
            env.lines().any(|line| line == format!("{name}={value}")),
            "{name} not set"
        );
    }
    assert!(env
        .lines()
        .any(|l| l == "OPENAI_BASE_URL=http://llm.site.example:8080/v1"));
    assert!(env.lines().any(|l| l == "OPENAI_API_KEY=test-only"));

    let args: Vec<String> = std::fs::read_to_string(ws.path().join("seen-args"))
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    let after = |flag: &str| {
        let at = args
            .iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("no {flag}"));
        args[at + 1].clone()
    };
    assert_eq!(after("--provider"), "orbit-platform");
    assert_eq!(after("--model"), "site-model");

    let models: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(ws.path().join("seen-models.json")).unwrap())
            .unwrap();
    let providers = models["providers"].as_object().unwrap();
    assert_eq!(providers.len(), 1, "only the platform provider is defined");
    let provider = &providers["orbit-platform"];
    assert_eq!(provider["baseUrl"], "http://llm.site.example:8080/v1");
    assert_eq!(provider["models"].as_array().unwrap().len(), 1);
    assert_eq!(provider["models"][0]["id"], "site-model");
    assert_eq!(provider["models"][0]["contextWindow"], 32_768);
    assert_eq!(provider["models"][0]["maxTokens"], 4_096);
    // Pi reads each header from the environment, whatever characters its value has.
    for (name, value) in [("X-Tenant", "orbit"), ("X-Gateway-Key", "$test-only!key")] {
        let reference = provider["headers"][name].as_str().unwrap();
        let variable = reference.strip_prefix('$').unwrap();
        assert!(
            env.lines()
                .any(|line| line == format!("{variable}={value}")),
            "{name}: {reference}"
        );
    }
    assert!(
        !models.to_string().contains("test-only"),
        "the credential is not written to disk"
    );
}

/// #708: a platform provider saved without a key. What the operator's environment sets for
/// the endpoint or key must not reach Pi; Pi then refuses to run, and says what to change.
#[tokio::test]
async fn pi_platform_without_a_key_takes_no_endpoint_or_key_from_the_operator() {
    let _serial = SERIAL.lock().await;
    let stubs = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let adapter = PiHarnessAdapter;
    let mut request = execution_request(&adapter, "go");
    request.workspace.root = ws.path().to_string_lossy().into_owned();
    request.model = Some(orbit_contracts::ResolvedModel {
        selection: orbit_contracts::ModelSelection::Platform {
            provider_id: uuid::Uuid::now_v7(),
            provider_name: "internal".into(),
            model: "site-model".into(),
        },
        endpoint: Some(orbit_contracts::ModelEndpoint {
            base_url: "http://llm.site.example:8080/v1".into(),
            model: "site-model".into(),
            protocol: Default::default(),
            headers: Default::default(),
            request_params: serde_json::json!({}),
            compat: Default::default(),
            context_window: None,
            max_output_tokens: None,
        }),
        credential: None,
    });
    request.extra_env = [
        ("OPENAI_BASE_URL", "https://api.public.example/v1"),
        ("OPENAI_API_KEY", "from-the-profile"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    request.harness_config = serde_json::json!({ "binary": write_stub(
        stubs.path(),
        r#"env > seen-env
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"ok"}],"stopReason":"stop"}}'"#,
    ) });
    adapter.execute(request).await.unwrap();
    let env = std::fs::read_to_string(ws.path().join("seen-env")).unwrap();
    assert!(env
        .lines()
        .any(|l| l == "OPENAI_BASE_URL=http://llm.site.example:8080/v1"));
    assert!(
        !env.lines().any(|l| l.starts_with("OPENAI_API_KEY=")),
        "{env}"
    );
}

fn fixture(name: &str) -> String {
    format!(
        "{}/tests/fixtures/pi-1.5.2/{name}",
        env!("CARGO_MANIFEST_DIR")
    )
}

/// #708: Pi 1.5.2's own output when its endpoint answers 503, and when nothing listens,
/// recorded by scripts/review/offline-pi. Pi exits 0 in both; the run must still fail.
#[tokio::test]
async fn recorded_pi_endpoint_outages_fail_the_run() {
    let _serial = SERIAL.lock().await;
    for (name, expected) in [
        ("endpoint-503.jsonl", "503"),
        ("endpoint-refusing.jsonl", "ECONNREFUSED"),
    ] {
        let stubs = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let adapter = PiHarnessAdapter;
        let mut request = execution_request(&adapter, "go");
        request.workspace.root = ws.path().to_string_lossy().into_owned();
        request.harness_config = serde_json::json!({ "binary": write_stub(
            stubs.path(),
            &format!("cat '{}'", fixture(name)),
        ) });
        let outcome = adapter.execute(request).await.unwrap();
        assert_eq!(outcome.status, ExecutionStatus::Failed, "{name}");
        assert!(outcome.output.is_none(), "{name}");
        let message = outcome.error.unwrap().message;
        assert!(message.contains(expected), "{name}: {message}");
    }
}

/// #708: Pi 1.5.2's stderr and exit status for a platform provider without a credential.
#[tokio::test]
async fn recorded_pi_missing_credential_says_what_to_change_in_orbit() {
    let _serial = SERIAL.lock().await;
    let stubs = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let adapter = PiHarnessAdapter;
    let mut request = execution_request(&adapter, "go");
    request.workspace.root = ws.path().to_string_lossy().into_owned();
    request.harness_config = serde_json::json!({ "binary": write_stub(
        stubs.path(),
        &format!("cat '{}' >&2\nexit 1", fixture("no-credential.stderr")),
    ) });
    let outcome = adapter.execute(request).await.unwrap();
    assert_eq!(outcome.status, ExecutionStatus::Failed);
    let message = outcome.error.unwrap().message;
    assert!(
        message.contains("API key for the ORBIT model provider"),
        "{message}"
    );
    assert!(!message.contains("/login"), "{message}");
}

/// A harness can print many warnings before the reason it stopped.
#[tokio::test]
async fn the_last_error_line_of_a_noisy_harness_is_shown() {
    let _serial = SERIAL.lock().await;
    let noisy = "i=0; while [ $i -lt 600 ]; do echo \"warning $i: something é is deprecated\" >&2; i=$((i+1)); done\necho 'the real reason' >&2\nexit 1";
    for (adapter, name) in [
        (&PiHarnessAdapter as &dyn HarnessAdapter, "pi"),
        (&OpenCodeHarnessAdapter, "opencode"),
        (&orbit_harness::ClaudeCodeHarnessAdapter, "claude"),
    ] {
        let stubs = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let mut request = execution_request(adapter, "go");
        request.workspace.root = ws.path().to_string_lossy().into_owned();
        request.harness_config = serde_json::json!({ "binary": write_stub(stubs.path(), noisy) });
        let outcome = adapter.execute(request).await.unwrap();
        assert_eq!(outcome.status, ExecutionStatus::Failed, "{name}");
        let message = outcome.error.unwrap().message;
        assert!(message.ends_with("the real reason"), "{name}: {message}");
        assert!(message.contains("[truncated]"), "{name}: {message}");
        assert!(message.len() < 4_200, "{name}: {}", message.len());
    }
}

/// The control plane starts a new session when it knows that the old one is gone.
#[tokio::test]
async fn a_lost_claude_code_session_has_its_own_code() {
    let _serial = SERIAL.lock().await;
    let adapter = orbit_harness::ClaudeCodeHarnessAdapter;
    for (reason, code) in [
        (
            "resume_target_not_found",
            serde_json::json!(orbit_contracts::SESSION_MISSING_CODE),
        ),
        ("other", serde_json::Value::Null),
    ] {
        for exit in [0, 1] {
            let stubs = tempfile::tempdir().unwrap();
            let ws = tempfile::tempdir().unwrap();
            let script = format!(
                r#"echo '{{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No conversation found with session ID: abc"],"startup_failure_reason":"{reason}"}}'
exit {exit}"#
            );
            let mut request = execution_request(&adapter, "go");
            request.workspace.root = ws.path().to_string_lossy().into_owned();
            request.harness_config =
                serde_json::json!({ "binary": write_stub(stubs.path(), &script) });
            let outcome = adapter.execute(request).await.unwrap();
            assert_eq!(outcome.status, ExecutionStatus::Failed);
            let error = outcome.error.unwrap();
            assert!(
                error.message.contains("No conversation found"),
                "{}",
                error.message
            );
            assert_eq!(error.details["code"], code, "{reason} {exit}");
        }
    }
}
