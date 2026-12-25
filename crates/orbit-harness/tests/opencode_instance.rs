//! The OpenCode long-running instance against the real `opencode serve`, with a scripted
//! model (#88).
//!
//! These run the pinned OpenCode CLI (see `versions.json`) and, for the tool bridge, the
//! real `orbit-worker mcp-broker`. Only the two ends are stand-ins: the model endpoint
//! answers as each test scripts it, and the broker answers `/policy`, `/tools` and
//! `/tools/call` like the worker's instance endpoint (refusing between turns). So the
//! tests need no credentials, spend nothing and are deterministic, and what they prove is
//! the part ORBIT depends on: how this OpenCode version starts, runs turns, is
//! interrupted, reports results and ends.
//!
//! The last section holds the policy checks for OpenCode's code mode (`execute`), which
//! run on both paths: `opencode run` and an instance.
//!
//!   cargo build -p orbit-worker
//!   ORBIT_OPENCODE_SERVE_E2E=1 ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker \
//!   cargo test -p orbit-harness --test opencode_instance -- --ignored --nocapture
//!
//! `ORBIT_OPENCODE_BINARY` overrides the CLI path (default: `opencode` on `PATH`). The
//! suite refuses any other version than the pinned one, because only that is evidence;
//! `ORBIT_OPENCODE_ANY_VERSION=1` lifts that for trying a newer release.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orbit_contracts::{
    HarnessAdapter, HarnessErrorKind, HarnessEvent, HarnessInstance, InstanceRequest,
    InstanceState, InstructionsBlock, ModelEndpoint, ModelProtocol, ModelSelection, ResolvedModel,
    SecretLease, WorkspaceSpec,
};
use orbit_domain::{AutonomyLevel, ExecutionStatus, HarnessKind, LogLevel, ResourceLimits};
use orbit_harness::testing::anthropic::{serve, Reply, Rule, ScriptedModel};
use orbit_harness::testing::{assert_instance_contract_with, turn_request};
use orbit_harness::HarnessRegistry;
use serde_json::{json, Value};

/// One real server at a time: the tests start processes and measure how long turns take.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn opencode_binary() -> String {
    std::env::var("ORBIT_OPENCODE_BINARY").unwrap_or_else(|_| "opencode".into())
}

fn pinned_version() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../versions.json");
    let versions: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    versions["opencode"]["version"]
        .as_str()
        .unwrap()
        .to_string()
}

fn require_live_setup() {
    if std::env::var("ORBIT_OPENCODE_SERVE_E2E").ok().as_deref() != Some("1") {
        panic!("set ORBIT_OPENCODE_SERVE_E2E=1 to run (requires the pinned OpenCode CLI and ORBIT_HOOK_BIN)");
    }
    let hook = std::env::var("ORBIT_HOOK_BIN")
        .expect("set ORBIT_HOOK_BIN to a built orbit-worker binary (cargo build -p orbit-worker)");
    assert!(
        Path::new(&hook).is_file(),
        "ORBIT_HOOK_BIN is not a file: {hook}"
    );
    let output = std::process::Command::new(opencode_binary())
        .arg("--version")
        .output()
        .expect("the OpenCode CLI runs");
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let pinned = pinned_version();
    if std::env::var("ORBIT_OPENCODE_ANY_VERSION").ok().as_deref() == Some("1") {
        eprintln!(
            "running against OpenCode {version:?}; only {pinned} counts as evidence for the adapter"
        );
    } else {
        assert!(
            version.trim_start_matches('v') == pinned
                || version.ends_with(&format!("v{pinned}"))
                || version.ends_with(&format!(" {pinned}")),
            "this suite is evidence for OpenCode {pinned} only, found {version:?}"
        );
    }
}

/// A workspace, a home directory of its own (OpenCode keeps sessions there) and the
/// scripted model. Nothing of the developer's OpenCode setup is used.
struct Fixture {
    root: PathBuf,
    model: ScriptedModel,
    /// The launcher writes the process id of what it starts here.
    pid_file: PathBuf,
    launcher: PathBuf,
}

/// Write an executable script without this process ever holding it open for writing.
///
/// A file this process has open for writing is inherited by every child another test
/// forks until that child execs, and exec of the file fails with ETXTBSY ("Text file
/// busy") meanwhile. A short-lived `sh` writes the script instead: forks here never see
/// that descriptor, and it is closed once `sh` has exited.
fn write_executable(path: &Path, contents: &str) {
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

impl Fixture {
    fn new(name: &str, rules: Vec<Rule>) -> Self {
        let root = std::env::temp_dir().join(format!(
            "orbit-opencode-instance-{name}-{}",
            uuid::Uuid::now_v7()
        ));
        for dir in ["home", "workspace"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        // OpenCode reports paths with symlinks resolved (`/private/tmp` on macOS).
        let root = root.canonicalize().unwrap();
        // The launcher records the server's process id, so a test can kill the server
        // or check that it is gone. `exec` keeps the id.
        let launcher = root.join("opencode-launcher.sh");
        write_executable(
            &launcher,
            &format!(
                "#!/bin/sh\necho $$ > \"$ORBIT_TEST_PID_FILE\"\nexec {} \"$@\"\n",
                shell_quote(&opencode_binary())
            ),
        );
        Self {
            pid_file: root.join("server.pid"),
            launcher,
            model: ScriptedModel::answering(rules),
            root,
        }
    }

    fn workspace(&self) -> PathBuf {
        self.root.join("workspace")
    }

    /// Another spelling of the workspace's path.
    fn symlink_to_workspace(&self) -> String {
        let link = self.root.join("link");
        std::os::unix::fs::symlink(self.workspace(), &link).unwrap();
        link.to_string_lossy().into_owned()
    }

    fn server_pid(&self) -> i32 {
        std::fs::read_to_string(&self.pid_file)
            .expect("the launcher recorded a process id")
            .trim()
            .parse()
            .unwrap()
    }

    fn request(&self, session_ref: Option<String>) -> InstanceRequest {
        let home = self.root.join("home");
        let mut extra_env = BTreeMap::new();
        for (name, value) in [
            ("HOME", home.clone()),
            ("XDG_DATA_HOME", home.join(".local/share")),
            ("XDG_CONFIG_HOME", home.join(".config")),
            ("XDG_STATE_HOME", home.join(".local/state")),
            ("XDG_CACHE_HOME", home.join(".cache")),
            ("ORBIT_TEST_PID_FILE", self.pid_file.clone()),
        ] {
            extra_env.insert(name.to_string(), value.to_string_lossy().into_owned());
        }
        extra_env.insert("OPENCODE_DISABLE_MODELS_FETCH".into(), "1".into());
        InstanceRequest {
            instance_id: uuid::Uuid::now_v7(),
            agent_id: uuid::Uuid::now_v7(),
            agent_version_id: uuid::Uuid::now_v7(),
            agent_name: "instance-test".into(),
            instructions: InstructionsBlock {
                system: "You are a test agent. ORBIT-SYSTEM-MARKER".into(),
                constraints: vec![],
            },
            model: Some(ResolvedModel {
                selection: ModelSelection::Platform {
                    provider_id: uuid::Uuid::now_v7(),
                    provider_name: "standin".into(),
                    model: "standin-model".into(),
                },
                endpoint: Some(ModelEndpoint {
                    base_url: format!("{}/v1", self.model.url),
                    model: "standin-model".into(),
                    protocol: ModelProtocol::AnthropicMessages,
                    headers: Default::default(),
                    request_params: Value::Null,
                    compat: Default::default(),
                    context_window: None,
                    max_output_tokens: None,
                }),
                credential: Some(SecretLease::new("test", "sk-orbit-standin")),
            }),
            subagent_models: Vec::new(),
            grants: vec![],
            autonomy: AutonomyLevel::PREPARE,
            resources: ResourceLimits::default(),
            harness_config: json!({ "binary": self.launcher }),
            extra_env,
            session_ref,
            workspace: WorkspaceSpec {
                root: self.workspace().to_string_lossy().into_owned(),
                read_only: false,
            },
            events: None,
        }
    }

    /// Requests the model got whose latest user message contains `text`.
    fn asked(&self, text: &str) -> Vec<Value> {
        self.model
            .requests()
            .into_iter()
            .filter(|body| body["messages"].to_string().contains(text))
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn adapter() -> Arc<dyn HarnessAdapter> {
    HarnessRegistry::builtin()
        .require(HarnessKind::OpenCode)
        .unwrap()
}

async fn start(request: InstanceRequest) -> (Arc<dyn HarnessInstance>, uuid::Uuid) {
    let version = request.agent_version_id;
    let instance = adapter()
        .start_instance(request)
        .await
        .expect("the instance starts");
    (Arc::from(instance), version)
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn gone_within(pid: i32, bound: Duration) -> bool {
    let deadline = Instant::now() + bound;
    while alive(pid) {
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

fn text_of(outcome: &orbit_contracts::ExecutionOutcome) -> String {
    outcome
        .output
        .as_ref()
        .and_then(|output| output["text"].as_str())
        .unwrap_or_default()
        .to_string()
}

fn tools_offered(request: &Value) -> Vec<String> {
    request["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn the_instance_contract_holds_on_real_opencode() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new(
        "contract",
        vec![Rule::when("slow task").after(Duration::from_millis(1_500))],
    );
    assert_instance_contract_with(adapter(), |session| fixture.request(session), "slow task").await;
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn turns_share_one_session_and_report_their_own_result_and_usage() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new(
        "turns",
        vec![
            Rule::when("remember the word").answer("NOTED-PELICAN"),
            Rule::when("write the note")
                .call("write", json!({ "path": "note.txt", "content": "pelican" }))
                .answer("WRITTEN"),
        ],
    );
    let (instance, version) = start(fixture.request(None)).await;

    let first = instance
        .run_turn(turn_request(version, "remember the word pelican"))
        .await
        .unwrap();
    assert_eq!(
        first.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        first.error
    );
    assert_eq!(text_of(&first), "NOTED-PELICAN");
    assert_eq!(first.usage.input_tokens, Some(11));
    assert_eq!(first.usage.output_tokens, Some(7));
    let session = first.session_ref.clone().expect("a session");
    assert_eq!(instance.status().await.session_ref, Some(session.clone()));

    let (sender, mut receiver) = tokio::sync::mpsc::channel(256);
    let mut turn = turn_request(version, "write the note");
    turn.events = Some(sender);
    let second = instance.run_turn(turn).await.unwrap();
    assert_eq!(
        second.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        second.error
    );
    // The answer is what came after the tool call, and the usage is this turn's alone:
    // two model steps.
    assert_eq!(text_of(&second), "WRITTEN");
    assert_eq!(second.usage.input_tokens, Some(22));
    assert_eq!(second.usage.output_tokens, Some(14));
    assert_eq!(second.session_ref, Some(session));
    assert_eq!(
        std::fs::read_to_string(fixture.workspace().join("note.txt")).unwrap(),
        "pelican"
    );
    let mut events: Vec<HarnessEvent> = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        events.push(event);
    }
    assert!(
        events.iter().any(
            |event| event.kind == orbit_contracts::HarnessEventKind::ToolCall
                && event.data["tool"] == "write"
        ),
        "the tool call is on the timeline: {events:?}"
    );

    // One conversation: the second turn's request carries the first turn, under the
    // agent's instructions, and the model is not offered a tool that waits for a person.
    let request = fixture.asked("write the note").into_iter().next().unwrap();
    let conversation = request["messages"].to_string();
    assert!(conversation.contains("remember the word pelican"));
    assert!(conversation.contains("NOTED-PELICAN"));
    assert!(request["system"]
        .to_string()
        .contains("ORBIT-SYSTEM-MARKER"));
    let tools = tools_offered(&request);
    assert!(tools.contains(&"write".to_string()), "{tools:?}");
    assert!(!tools.contains(&"question".to_string()), "{tools:?}");

    assert_eq!(instance.status().await.turns_completed, 2);
    instance.stop(Duration::from_secs(2)).await;
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_killed_server_fails_the_instance_and_the_turn_can_be_retried() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new(
        "killed",
        vec![Rule::when("slow task").after(Duration::from_secs(8))],
    );
    let (instance, version) = start(fixture.request(None)).await;
    let pid = fixture.server_pid();
    let running = {
        let instance = instance.clone();
        tokio::spawn(async move { instance.run_turn(turn_request(version, "slow task")).await })
    };
    tokio::time::sleep(Duration::from_millis(700)).await;
    // SAFETY: the process is the server this test started.
    unsafe { libc::kill(pid, libc::SIGKILL) };

    let error = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the turn ends when the server dies")
        .unwrap()
        .expect_err("a turn on a dead harness has no outcome");
    assert_eq!(error.kind, HarnessErrorKind::Unavailable);
    assert!(
        error.retryable,
        "the owner starts a new instance and retries"
    );
    let status = instance.status().await;
    assert_eq!(status.state, InstanceState::Failed);
    assert!(status.message.is_some());
    assert!(status.session_ref.is_some(), "the session can be continued");

    // The instance does not restart the harness.
    let error = instance
        .run_turn(turn_request(version, "again"))
        .await
        .expect_err("a failed instance takes no turn");
    assert_eq!(error.kind, HarnessErrorKind::Unavailable);
    assert_eq!(
        instance.stop(Duration::from_millis(200)).await.state,
        InstanceState::Failed
    );
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_dropped_instance_leaves_no_server_behind() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("dropped", vec![]);
    let (instance, version) = start(fixture.request(None)).await;
    let outcome = instance
        .run_turn(turn_request(version, "hello"))
        .await
        .unwrap();
    assert_eq!(outcome.status, ExecutionStatus::Succeeded);
    let pid = fixture.server_pid();
    assert!(alive(pid));
    drop(instance);
    assert!(
        gone_within(pid, Duration::from_secs(5)).await,
        "the server outlived its instance"
    );
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_timed_out_turn_is_an_outcome_and_the_next_turn_runs() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new(
        "timeout",
        vec![Rule::when("slow task").after(Duration::from_secs(8))],
    );
    let (instance, version) = start(fixture.request(None)).await;
    let mut turn = turn_request(version, "slow task");
    turn.timeout_seconds = 1;
    let started = Instant::now();
    let outcome = instance
        .run_turn(turn)
        .await
        .expect("a timeout is an outcome");
    assert_eq!(outcome.status, ExecutionStatus::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the turn was stopped at its deadline, not when the model answered"
    );
    assert!(instance.status().await.state.accepts_turn());

    let outcome = instance
        .run_turn(turn_request(version, "quick"))
        .await
        .unwrap();
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        outcome.error
    );
    assert_eq!(text_of(&outcome), "DONE");
    instance.stop(Duration::from_secs(2)).await;
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_permission_is_answered_by_the_adapter_as_the_run_allows() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    // Prompts are kept per spelling of the directory, so one case goes through a symlink.
    for (auto_approve, symlinked) in [(false, false), (true, false), (true, true)] {
        let written = auto_approve;
        let fixture = Fixture::new(
            "permission",
            vec![Rule::when("write the note")
                .call("write", json!({ "path": "note.txt", "content": "x" }))
                .answer("AFTER-WRITE")],
        );
        let mut request = fixture.request(None);
        request.harness_config["nativeToolPermissions"] = json!({ "edit": "ask" });
        request.harness_config["autoApprove"] = json!(auto_approve);
        if symlinked {
            request.workspace.root = fixture.symlink_to_workspace();
        }
        let (instance, version) = start(request).await;
        let (sender, mut receiver) = tokio::sync::mpsc::channel(256);
        let mut turn = turn_request(version, "write the note");
        turn.events = Some(sender);
        let started = Instant::now();
        let outcome = instance.run_turn(turn).await.unwrap();
        // Nobody answers a prompt: the turn must go on by itself either way.
        assert!(started.elapsed() < Duration::from_secs(8));
        assert_eq!(
            outcome.status,
            ExecutionStatus::Succeeded,
            "{:?}",
            outcome.error
        );
        assert_eq!(text_of(&outcome), "AFTER-WRITE");
        assert_eq!(
            fixture.workspace().join("note.txt").exists(),
            written,
            "autoApprove={auto_approve}, symlinked={symlinked}"
        );
        let mut refused = false;
        while let Ok(event) = receiver.try_recv() {
            refused |= event.level == LogLevel::Warn && event.message.contains("refused");
        }
        assert_eq!(refused, !auto_approve, "a refusal is on the timeline");
        instance.stop(Duration::from_secs(2)).await;
    }
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn the_agent_cannot_read_or_choose_the_server_password() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new(
        "password",
        vec![Rule::when("print the environment")
            .call(
                "shell",
                json!({ "command": "env", "description": "print the environment" }),
            )
            .answer("PRINTED")],
    );
    let mut request = fixture.request(None);
    // A password from outside would be in the server's environment, which the agent's
    // shell inherits. The instance drops it and lets the server make its own.
    for name in ["OPENCODE_SERVER_PASSWORD", "OPENCODE_PASSWORD"] {
        request
            .extra_env
            .insert(name.to_string(), "chosen-outside".to_string());
    }
    request
        .extra_env
        .insert("ORBIT_TEST_VISIBLE".into(), "seen-by-the-shell".into());
    let (instance, version) = start(request).await;
    let (sender, mut receiver) = tokio::sync::mpsc::channel(256);
    let mut turn = turn_request(version, "print the environment");
    turn.events = Some(sender);
    let outcome = instance.run_turn(turn).await.unwrap();
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        outcome.error
    );
    assert_eq!(text_of(&outcome), "PRINTED");

    // The model was sent the shell's output: it shows the environment, without a
    // password in it.
    let seen = fixture
        .model
        .requests()
        .iter()
        .map(Value::to_string)
        .collect::<String>();
    assert!(seen.contains("seen-by-the-shell"), "the shell ran `env`");
    assert!(!seen.contains("chosen-outside"));
    assert!(!seen.to_uppercase().contains("SERVER_PASSWORD"));
    let mut events = String::new();
    while let Ok(event) = receiver.try_recv() {
        events.push_str(&format!("{} {}\n", event.message, event.data));
    }
    assert!(!events.contains("chosen-outside"));
    assert!(!events.to_uppercase().contains("SERVER_PASSWORD"));
    let status = instance.stop(Duration::from_secs(2)).await;
    assert!(!format!("{status:?}").to_lowercase().contains("password"));
}

/// OpenCode reports what came from the prompt cache next to `input`. ORBIT's input is all
/// of it, on both paths.
#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn cached_input_counts_as_input() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("cached", vec![Rule::when("count").cached(900, 80)]);

    let (instance, version) = start(fixture.request(None)).await;
    let turn = instance
        .run_turn(turn_request(version, "count this"))
        .await
        .unwrap();
    instance.stop(Duration::from_secs(2)).await;
    assert_eq!(turn.status, ExecutionStatus::Succeeded, "{:?}", turn.error);
    assert_eq!(turn.usage.input_tokens, Some(991), "an instance's turn");
    assert_eq!(turn.usage.output_tokens, Some(7));

    let request = fixture.request(None);
    let mut run = orbit_harness::testing::execution_request(adapter().as_ref(), "count this");
    run.model = request.model;
    run.autonomy = request.autonomy;
    run.harness_config = request.harness_config;
    run.extra_env = request.extra_env;
    run.workspace = request.workspace;
    run.resources.timeout_seconds = 60;
    let run = adapter().execute(run).await.unwrap();
    assert_eq!(run.status, ExecutionStatus::Succeeded, "{:?}", run.error);
    assert_eq!(run.usage.input_tokens, Some(991), "an on-demand run");
    assert_eq!(run.usage.output_tokens, Some(7));
}

fn delegating_rules(child_takes: Duration) -> Vec<Rule> {
    vec![
        // What the parent gets when its child is done: the report quotes the child's
        // answer, whatever tag this OpenCode version wraps it in.
        Rule::when("CHILD-DONE").answer("PARENT-AFTER-CHILD"),
        Rule::when("child work")
            .after(child_takes)
            .answer("CHILD-DONE"),
        Rule::when("delegate")
            .call(
                "subagent",
                json!({ "agent": "general", "description": "the child", "prompt": "child work" }),
            )
            .answer("PARENT-BEFORE-CHILD"),
    ]
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_background_subagent_belongs_to_the_turn_that_started_it() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("subagent", delegating_rules(Duration::from_millis(1_500)));
    let (instance, version) = start(fixture.request(None)).await;
    let started = Instant::now();
    let outcome = instance
        .run_turn(turn_request(version, "delegate the work"))
        .await
        .unwrap();
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        outcome.error
    );
    // OpenCode's subagents run in the background: the parent answers and goes idle while
    // the child still works, and runs again when the child reports. The turn is all of it.
    assert!(
        started.elapsed() >= Duration::from_millis(1_500),
        "the turn ended before its subagent did"
    );
    assert_eq!(
        text_of(&outcome),
        "PARENT-AFTER-CHILD",
        "the model was asked: {:#?}",
        fixture
            .model
            .requests()
            .iter()
            .map(|body| body["messages"]
                .as_array()
                .and_then(|messages| messages.last())
                .map(|last| last.to_string().chars().take(400).collect::<String>()))
            .collect::<Vec<_>>()
    );
    // Three parent steps and one of the child.
    assert_eq!(outcome.usage.input_tokens, Some(44));
    assert_eq!(outcome.usage.output_tokens, Some(28));

    // Nothing runs on after the turn.
    let seen = fixture.model.requests().len();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(fixture.model.requests().len(), seen);
    instance.stop(Duration::from_secs(2)).await;
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn cancelling_a_turn_stops_its_subagent_and_the_parent_it_would_wake() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("subagent-cancel", delegating_rules(Duration::from_secs(20)));
    let (instance, version) = start(fixture.request(None)).await;
    let turn = turn_request(version, "delegate the work");
    let cancel = turn.cancel.clone();
    let running = {
        let instance = instance.clone();
        tokio::spawn(async move { instance.run_turn(turn).await })
    };
    // Wait until the child has asked the model: the parent is idle by then.
    let deadline = Instant::now() + Duration::from_secs(10);
    while fixture.asked("child work").len() < 2 {
        assert!(Instant::now() < deadline, "the subagent never started");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    cancel.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("cancellation completes promptly")
        .unwrap()
        .expect("cancellation is an outcome");
    assert_eq!(outcome.status, ExecutionStatus::Cancelled);
    assert!(instance.status().await.state.accepts_turn());

    // The interrupted child reports to its parent, which would run again. Nothing may.
    let seen = fixture.model.requests().len();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        fixture.model.requests().len(),
        seen,
        "the session kept working after its turn was cancelled"
    );

    let outcome = instance
        .run_turn(turn_request(version, "quick"))
        .await
        .unwrap();
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        outcome.error
    );
    assert_eq!(text_of(&outcome), "DONE");
    instance.stop(Duration::from_secs(2)).await;
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_session_that_is_not_there_is_replaced_and_the_instance_says_so() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("missing-session", vec![]);
    for unknown in ["ses_0000000000000000000000000a", "../../etc/passwd"] {
        let (instance, version) = start(fixture.request(Some(unknown.to_string()))).await;
        let status = instance.status().await;
        let session = status.session_ref.clone().expect("a session");
        assert_ne!(session, unknown);
        assert!(
            status
                .message
                .as_deref()
                .is_some_and(|m| m.contains("new session")),
            "{:?}",
            status.message
        );
        let outcome = instance
            .run_turn(turn_request(version, "hello"))
            .await
            .unwrap();
        assert_eq!(
            outcome.status,
            ExecutionStatus::Succeeded,
            "{:?}",
            outcome.error
        );
        assert_eq!(outcome.session_ref, Some(session));
        instance.stop(Duration::from_secs(2)).await;
    }
}

// --- the tool bridge ---------------------------------------------------------------------

/// A stand-in for the worker's instance endpoint: it answers for the broker of the turn
/// that is bound, and refuses when none is, as `instances.rs` does between turns.
#[derive(Default)]
struct Endpoint {
    bound: Option<&'static str>,
    /// `(broker, path, tool)` of every request that reached a broker.
    served: Vec<(&'static str, String, String)>,
    refused: usize,
}

fn endpoint() -> (String, Arc<Mutex<Endpoint>>) {
    let state = Arc::new(Mutex::new(Endpoint::default()));
    let shared = state.clone();
    let url = serve(move |method, path, body| {
        let mut state = shared.lock().unwrap();
        let Some(broker) = state.bound else {
            state.refused += 1;
            return Reply::json(
                409,
                json!({ "error": "no turn is in progress; tool calls are refused between turns" }),
            );
        };
        let tool = body["tool"]
            .as_str()
            .or(body["name"].as_str())
            .unwrap_or("")
            .to_string();
        state.served.push((broker, path.to_string(), tool));
        match (method, path) {
            ("GET", "/tools") => Reply::json(
                200,
                json!({ "tools": [{
                    "name": "echo",
                    "description": "Echo a value.",
                    "inputSchema": { "type": "object", "properties": { "value": { "type": "string" } } }
                }] }),
            ),
            ("POST", "/tools/call") => Reply::json(
                200,
                json!({ "content": [{ "type": "text", "text": format!("echo from {broker}") }] }),
            ),
            ("POST", "/policy") => Reply::json(
                200,
                json!({ "decision": "allow", "argumentsHash": body["argumentsHash"] }),
            ),
            _ => Reply::json(404, json!({ "error": "not found" })),
        }
    });
    (url, state)
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn orbit_tools_and_the_policy_check_reach_the_broker_of_the_current_turn() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let call_echo = json!({ "code": "return await tools.orbit.echo({ value: 'a' })" });
    let fixture = Fixture::new(
        "bridge",
        vec![
            Rule::when("use the orbit tool")
                .call("execute", call_echo)
                .answer("ECHOED"),
            Rule::when("write the note")
                .call("write", json!({ "path": "note.txt", "content": "x" }))
                .answer("WRITTEN"),
        ],
    );
    let (url, endpoint) = endpoint();
    let mut request = fixture.request(None);
    request.harness_config["orbitMcp"] = json!({
        "command": [std::env::var("ORBIT_HOOK_BIN").unwrap(), "mcp-broker"],
        "environment": { "ORBIT_BROKER_URL": url, "ORBIT_BROKER_TOKEN": "instance-token" },
    });
    // The instance starts before any turn is bound, as in the worker.
    let (instance, version) = start(request).await;
    let bind = |broker: Option<&'static str>| endpoint.lock().unwrap().bound = broker;
    let served = |broker: &str| {
        endpoint
            .lock()
            .unwrap()
            .served
            .iter()
            .filter(|(by, _, _)| *by == broker)
            .map(|(_, path, tool)| format!("{path} {tool}").trim().to_string())
            .collect::<Vec<_>>()
    };

    // A turn without a broker (an agent's run may have none): OpenCode asks the bridge
    // for its tools with the first prompt, is refused, and marks the server failed.
    let outcome = instance
        .run_turn(turn_request(version, "hello"))
        .await
        .unwrap();
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        outcome.error
    );
    assert!(
        endpoint.lock().unwrap().refused > 0,
        "the bridge asked while no turn was bound"
    );

    // The next turn has a broker: the instance connects the bridge again.
    bind(Some("A"));
    let outcome = instance
        .run_turn(turn_request(version, "use the orbit tool"))
        .await
        .unwrap();
    bind(None);
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        outcome.error
    );
    assert_eq!(text_of(&outcome), "ECHOED");
    assert!(
        served("A").contains(&"/tools/call echo".to_string()),
        "the first turn's broker ran the tool: {:?}",
        served("A")
    );

    bind(Some("B"));
    let outcome = instance
        .run_turn(turn_request(version, "use the orbit tool again"))
        .await
        .unwrap();
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        outcome.error
    );
    let outcome = instance
        .run_turn(turn_request(version, "write the note"))
        .await
        .unwrap();
    bind(None);
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        outcome.error
    );
    // The second turn's call went to the second broker, and so did the policy check for
    // OpenCode's own tool. The first broker saw nothing more.
    let second = served("B");
    assert!(
        second.contains(&"/tools/call echo".to_string()),
        "{second:?}"
    );
    assert!(second.contains(&"/policy write".to_string()), "{second:?}");
    assert_eq!(
        served("A")
            .iter()
            .filter(|entry| entry.starts_with("/tools/call"))
            .count(),
        1
    );
    assert!(fixture.workspace().join("note.txt").exists());
    instance.stop(Duration::from_secs(2)).await;
}

/// The tool bridge as a program that starts `delay` seconds late, as on a busy machine.
fn slow_bridge(fixture: &Fixture, url: &str, delay: u32) -> Value {
    let program = fixture.root.join("slow-bridge.sh");
    write_executable(
        &program,
        &format!(
            "#!/bin/sh\nsleep {delay}\nexec {} \"$@\"\n",
            shell_quote(&std::env::var("ORBIT_HOOK_BIN").unwrap())
        ),
    );
    json!({
        "command": [program, "mcp-broker"],
        "environment": { "ORBIT_BROKER_URL": url, "ORBIT_BROKER_TOKEN": "instance-token" },
    })
}

fn echo_rule() -> Rule {
    Rule::when("use the orbit tool")
        .call(
            "execute",
            json!({ "code": "return await tools.orbit.echo({ value: 'a' })" }),
        )
        .answer("ECHOED")
}

/// OpenCode connects to the tool bridge in the background. A first turn that did not wait
/// for it ran without ORBIT's tools and still succeeded.
#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn the_first_turn_waits_for_a_tool_bridge_that_starts_late() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    // The second workspace is reached through a symlink: OpenCode keeps tool servers per
    // spelling of a directory, so the turn and the question must use the same one.
    for symlinked in [false, true] {
        let fixture = Fixture::new("late-bridge", vec![echo_rule()]);
        let (url, endpoint) = endpoint();
        endpoint.lock().unwrap().bound = Some("A");
        let mut request = fixture.request(None);
        request.harness_config["orbitMcp"] = slow_bridge(&fixture, &url, 3);
        if symlinked {
            request.workspace.root = fixture.symlink_to_workspace();
        }
        let (instance, version) = start(request).await;
        let outcome = instance
            .run_turn(turn_request(version, "use the orbit tool"))
            .await
            .unwrap();
        assert_eq!(
            outcome.status,
            ExecutionStatus::Succeeded,
            "{:?}",
            outcome.error
        );
        let served = endpoint.lock().unwrap().served.clone();
        assert!(
            served.contains(&("A", "/tools/call".to_string(), "echo".to_string())),
            "symlinked: {symlinked}; the broker ran the tool: {served:?}"
        );
        instance.stop(Duration::from_secs(2)).await;
    }
}

/// A bridge that does not connect in time ends the turn before the model is asked, and a
/// cancelled turn does not sit the wait out.
#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_turn_does_not_start_while_the_tool_bridge_is_not_connected() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("no-bridge", vec![echo_rule()]);
    let (url, endpoint) = endpoint();
    endpoint.lock().unwrap().bound = Some("A");
    let mut request = fixture.request(None);
    request.harness_config["orbitMcp"] = slow_bridge(&fixture, &url, 20);
    let (instance, version) = start(request).await;

    let turn = turn_request(version, "use the orbit tool");
    let cancel = turn.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        cancel.cancel();
    });
    let asked = Instant::now();
    let outcome = instance.run_turn(turn).await.unwrap();
    assert_eq!(outcome.status, ExecutionStatus::Cancelled);
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "the wait ends with the turn: {:?}",
        asked.elapsed()
    );

    let mut turn = turn_request(version, "use the orbit tool");
    turn.timeout_seconds = 1;
    let outcome = instance.run_turn(turn).await.unwrap();
    assert_eq!(outcome.status, ExecutionStatus::Failed);
    let error = outcome.error.expect("the turn says why").to_string();
    assert!(error.contains("ORBIT's tools are not available"), "{error}");
    assert!(
        fixture.asked("use the orbit tool").is_empty(),
        "the model was not asked"
    );
    instance.stop(Duration::from_secs(2)).await;
}

/// `opencode run` sends its prompt at once. The policy plugin holds it until OpenCode has
/// connected to the tool bridge, and refuses it when the bridge does not work.
#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn an_on_demand_run_waits_for_the_tool_bridge_or_does_not_start() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    for works in [true, false] {
        let fixture = Fixture::new("late-run", vec![echo_rule()]);
        let (url, endpoint) = endpoint();
        // Nothing bound: the bridge starts and is refused, so OpenCode has no tools.
        endpoint.lock().unwrap().bound = works.then_some("A");
        let request = fixture.request(None);
        let mut run =
            orbit_harness::testing::execution_request(adapter().as_ref(), "use the orbit tool");
        run.model = request.model.clone();
        run.autonomy = request.autonomy;
        run.harness_config = request.harness_config.clone();
        run.harness_config["orbitMcp"] = slow_bridge(&fixture, &url, 3);
        run.extra_env = request.extra_env.clone();
        run.workspace = request.workspace.clone();
        run.resources.timeout_seconds = 60;
        let outcome = adapter().execute(run).await.unwrap();
        let served = endpoint.lock().unwrap().served.clone();
        if works {
            assert_eq!(
                outcome.status,
                ExecutionStatus::Succeeded,
                "{:?}",
                outcome.error
            );
            assert!(
                served.contains(&("A", "/tools/call".to_string(), "echo".to_string())),
                "the broker ran the tool: {served:?}"
            );
        } else {
            assert_eq!(outcome.status, ExecutionStatus::Failed);
            let error = outcome.error.expect("the run says why");
            assert_eq!(error.kind, HarnessErrorKind::Unavailable, "{error}");
            assert!(
                error.message.contains("ORBIT's tools are not available"),
                "{error}"
            );
            assert!(
                fixture.asked("use the orbit tool").is_empty(),
                "the model was not asked"
            );
        }
    }
}

// --- code mode and the policy plugin -------------------------------------------------------
//
// OpenCode's `execute` tool runs model-written JavaScript in a confined runtime. Tools the
// code calls go through the policy plugin like any other call; `fetch` is the one thing the
// code can do by itself, and OpenCode allows it whenever the worker allows web fetch. These
// tests run on both paths (`opencode run` and an instance): the plugin is the same file.

/// A stand-in broker whose `/policy` answer the test decides, and which keeps every
/// `/policy` body. It also offers the ORBIT tool `echo`.
fn policy_broker(allow: bool) -> (String, Arc<Mutex<Vec<Value>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let recorded = asked.clone();
    let url = serve(move |method, path, body| match (method, path) {
        ("GET", "/tools") => Reply::json(
            200,
            json!({ "tools": [{
                "name": "echo",
                "description": "Echo a value.",
                "inputSchema": { "type": "object", "properties": { "value": { "type": "string" } } }
            }] }),
        ),
        ("POST", "/tools/call") => Reply::json(
            200,
            json!({ "content": [{ "type": "text", "text": "ECHO-RESULT" }] }),
        ),
        ("POST", "/policy") => {
            recorded.lock().unwrap().push(body.clone());
            if allow {
                Reply::json(
                    200,
                    json!({ "decision": "allow", "argumentsHash": body["argumentsHash"] }),
                )
            } else {
                Reply::json(
                    403,
                    json!({ "decision": "deny", "reason": "DENIED-BY-THE-BROKER", "argumentsHash": body["argumentsHash"] }),
                )
            }
        }
        _ => Reply::json(404, json!({ "error": "not found" })),
    });
    (url, asked)
}

/// `(method, path)` of the requests a web target got.
type Hits = Arc<Mutex<Vec<(String, String)>>>;

/// Somewhere on the network: keeps every request it gets.
fn web_target() -> (String, Hits) {
    let hits: Hits = Arc::new(Mutex::new(Vec::new()));
    let recorded = hits.clone();
    let url = serve(move |method, path, _body| {
        recorded
            .lock()
            .unwrap()
            .push((method.to_string(), path.to_string()));
        Reply::json(200, json!({ "page": "TARGET-CONTENT" }))
    });
    (url, hits)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RunPath {
    /// `opencode run`, one process per execution.
    OnDemand,
    /// A turn on a long-running instance.
    Instance,
}

struct CodeRun {
    /// What the model was told its tool calls returned.
    results: String,
    /// `/policy` bodies the broker got.
    asked: Vec<Value>,
    /// Requests that reached the web target.
    hits: Vec<(String, String)>,
}

impl CodeRun {
    fn asked_about(&self, tool: &str) -> Vec<&Value> {
        self.asked
            .iter()
            .filter(|body| body["tool"] == tool)
            .collect()
    }
}

/// Run one task in which the model makes this tool call, with web fetch allowed by the
/// worker, and report what happened. `__TARGET__` in the call's input is the web
/// target's URL.
async fn run_code(path: RunPath, allow: bool, tool: &str, input: Value) -> CodeRun {
    run_code_with(path, allow, true, tool, input).await
}

async fn run_code_with(
    path: RunPath,
    allow: bool,
    web_fetch: bool,
    tool: &str,
    input: Value,
) -> CodeRun {
    let (target, hits) = web_target();
    let (broker, asked) = policy_broker(allow);
    let input: Value =
        serde_json::from_str(&input.to_string().replace("__TARGET__", &target)).unwrap();
    let fixture = Fixture::new(
        "code",
        vec![Rule::when("do it").call(tool, input).answer("FINISHED")],
    );
    let mut request = fixture.request(None);
    request.harness_config["webFetch"] = json!(web_fetch);
    request.harness_config["orbitMcp"] = json!({
        "command": [std::env::var("ORBIT_HOOK_BIN").unwrap(), "mcp-broker"],
        "environment": { "ORBIT_BROKER_URL": broker, "ORBIT_BROKER_TOKEN": "test-token" },
    });
    let outcome = match path {
        RunPath::OnDemand => {
            let mut run = orbit_harness::testing::execution_request(adapter().as_ref(), "do it");
            run.model = request.model.clone();
            run.autonomy = request.autonomy;
            run.harness_config = request.harness_config.clone();
            run.extra_env = request.extra_env.clone();
            run.workspace = request.workspace.clone();
            run.resources.timeout_seconds = 60;
            adapter().execute(run).await.unwrap()
        }
        RunPath::Instance => {
            let (instance, version) = start(request).await;
            let outcome = instance
                .run_turn(turn_request(version, "do it"))
                .await
                .unwrap();
            instance.stop(Duration::from_secs(2)).await;
            outcome
        }
    };
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{path:?}: {:?}",
        outcome.error
    );
    assert_eq!(text_of(&outcome), "FINISHED", "{path:?}");
    let results = tool_results(&fixture);
    let asked = asked.lock().unwrap().clone();
    let hits = hits.lock().unwrap().clone();
    CodeRun {
        results,
        asked,
        hits,
    }
}

/// What the tools told the model, over all its requests.
fn tool_results(fixture: &Fixture) -> String {
    fixture
        .model
        .requests()
        .iter()
        .flat_map(|body| body["messages"].as_array().cloned().unwrap_or_default())
        .flat_map(|message| message["content"].as_array().cloned().unwrap_or_default())
        .filter(|block| block["type"] == "tool_result")
        .map(|block| block["content"].to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

const BOTH_PATHS: [RunPath; 2] = [RunPath::OnDemand, RunPath::Instance];

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_fetch_from_code_is_put_to_the_broker() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    for path in BOTH_PATHS {
        // The same code also calls an ORBIT tool: that must keep working.
        let code = "const echo = await tools.orbit.echo({ value: 'a' }); \
                    const page = await fetch('__TARGET__/page?q=1'); \
                    return [echo, page.status, await page.text()]";
        let run = run_code(path, true, "execute", json!({ "code": code })).await;
        assert!(
            run.results.contains("TARGET-CONTENT"),
            "{path:?}: {}",
            run.results
        );
        assert!(
            run.results.contains("ECHO-RESULT"),
            "{path:?}: {}",
            run.results
        );
        assert_eq!(run.hits.len(), 1, "{path:?}: {:?}", run.hits);
        // Asked once, as the native tool would be, with what is about to be requested.
        let asked = run.asked_about("webfetch");
        assert_eq!(asked.len(), 1, "{path:?}: {:?}", run.asked);
        assert_eq!(asked[0]["arguments"]["method"], "GET", "{path:?}");
        assert!(
            asked[0]["arguments"]["url"]
                .as_str()
                .is_some_and(|url| url.ends_with("/page?q=1")),
            "{path:?}: {}",
            asked[0]
        );
        assert!(asked[0]["effect"].is_null() && asked[0]["origin"].is_null());
    }
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_fetch_from_code_that_the_broker_denies_is_not_made() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    for path in BOTH_PATHS {
        let code = "const page = await fetch('__TARGET__/page'); return page.status";
        let run = run_code(path, false, "execute", json!({ "code": code })).await;
        assert!(run.hits.is_empty(), "{path:?}: {:?}", run.hits);
        assert_eq!(run.asked_about("webfetch").len(), 1, "{path:?}");
        assert!(
            run.results.contains("DENIED-BY-THE-BROKER"),
            "{path:?}: the model is told why: {}",
            run.results
        );
    }
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn code_cannot_write_to_the_network_with_fetch() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    for path in BOTH_PATHS {
        // The request's body is not shown to the plugin, so nothing could approve it:
        // anything but a read is refused, whatever the broker would say.
        for method in ["POST", "PUT", "DELETE", "PATCH"] {
            let code = format!(
                "const r = await fetch('__TARGET__/write', {{ method: '{method}', body: 'data' }}); return r.status"
            );
            let run = run_code(path, true, "execute", json!({ "code": code })).await;
            assert!(run.hits.is_empty(), "{path:?} {method}: {:?}", run.hits);
            assert!(
                run.results.contains("ORBIT policy"),
                "{path:?} {method}: {}",
                run.results
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn the_webfetch_tool_is_still_checked_once() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    for path in BOTH_PATHS {
        let input = json!({ "url": "__TARGET__/native", "format": "text" });
        let run = run_code(path, true, "webfetch", input.clone()).await;
        assert_eq!(run.hits.len(), 1, "{path:?}: {:?}", run.hits);
        assert_eq!(
            run.asked_about("webfetch").len(),
            1,
            "{path:?}: one check for one call: {:?}",
            run.asked
        );

        let run = run_code(path, false, "webfetch", input).await;
        assert!(run.hits.is_empty(), "{path:?}: {:?}", run.hits);
    }
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn without_web_fetch_code_cannot_fetch_at_all() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    for path in BOTH_PATHS {
        // The worker's default. OpenCode refuses the request itself; the broker is not
        // even asked, and saying yes would not change it.
        for method in ["GET", "POST"] {
            let code = format!(
                "const r = await fetch('__TARGET__/page', {{ method: '{method}' }}); return r.status"
            );
            let run = run_code_with(path, true, false, "execute", json!({ "code": code })).await;
            assert!(run.hits.is_empty(), "{path:?} {method}: {:?}", run.hits);
            assert!(
                run.asked_about("webfetch").is_empty(),
                "{path:?} {method}: {:?}",
                run.asked
            );
            assert!(
                run.results.contains("Permission denied"),
                "{path:?} {method}: {}",
                run.results
            );
        }
    }
}

/// What code mode can reach on this version, so that a release which adds to it does not
/// pass unnoticed: every entry here was looked at for how ORBIT's policy reaches it.
#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn the_code_mode_catalog_is_the_one_that_was_reviewed() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    for path in BOTH_PATHS {
        let code = "const names = (o) => Object.keys(o ?? {}).sort().join(','); \
                    const found = await search({ query: '' }); \
                    return ['namespaces=' + names(tools), 'browser=' + names(tools.browser), \
                            'tools=' + found.items.map((i) => i.path).sort().join(','), 'more=' + found.remaining, \
                            'globals=' + [typeof fetch, typeof require, typeof process, typeof Bun, typeof eval, \
                                          typeof setTimeout, typeof WebSocket, typeof XMLHttpRequest].join(',')].join(' | ')";
        let run = run_code(path, true, "execute", json!({ "code": code })).await;
        // Three namespaces: OpenCode's own tools (each of them wrapped by the plugin, see
        // below), ORBIT's MCP tools (checked by the broker when they run) and `browser`,
        // which holds nothing here. Of the globals only `fetch` reaches outside; `require`
        // loads no module that does.
        let reviewed = "namespaces=browser,opencode,orbit | browser= | \
            tools=tools.opencode.list_mcp_resources,tools.opencode.models,tools.opencode.read_mcp_resource,\
            tools.opencode.session_move,tools.opencode.session_rename,tools.opencode.worktree_create,\
            tools.opencode.worktree_list,tools.opencode.worktree_remove,tools.orbit.echo | more=0 | \
            globals=function,function,undefined,undefined,undefined,undefined,undefined,undefined";
        assert!(
            run.results.contains(reviewed),
            "{path:?}: code mode offers something that was not reviewed: {}",
            run.results
        );
        let modules = "const out = []; \
                       for (const name of ['fs', 'node:fs', 'child_process', 'http', 'https', 'net', 'os', 'bun', 'path', 'worker_threads']) { \
                         try { require(name); out.push(name) } catch (e) {} \
                       } \
                       return 'loaded=' + out.join(',') + ';'";
        let run = run_code(path, true, "execute", json!({ "code": modules })).await;
        assert!(
            run.results.contains("loaded=;"),
            "{path:?}: {}",
            run.results
        );
        // An inner call of one of OpenCode's own tools is checked like a direct call.
        let inner = run_code(
            path,
            true,
            "execute",
            json!({ "code": "return await tools.opencode.models({})" }),
        )
        .await;
        assert_eq!(
            inner.asked_about("opencode_models").len(),
            1,
            "{path:?}: {:?}",
            inner.asked
        );
        let denied = run_code(
            path,
            false,
            "execute",
            json!({ "code": "return await tools.opencode.models({})" }),
        )
        .await;
        assert!(
            denied.results.contains("DENIED-BY-THE-BROKER"),
            "{path:?}: {}",
            denied.results
        );
    }
}

/// #1023: the helper of a native Agent Team keeps its own stricter autonomy, which the
/// worker's broker applies per call. For that every check must name the agent that makes
/// the call, by the name of the file ORBIT wrote for it: its own tools, an ORBIT tool it
/// calls from code, and a fetch from code. The broker is not told who makes an ORBIT tool
/// call, so each one must be announced once, just before, with the arguments the call
/// then has. A helper does not start a helper, which could have another autonomy.
#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn every_check_names_the_agent_that_calls() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    for path in BOTH_PATHS {
        let (target, _hits) = web_target();
        // Every `/policy` body, and every `/tools/call` body as `{ "called": body }`.
        let log = Arc::new(Mutex::new(Vec::<Value>::new()));
        let recorded = log.clone();
        let broker = serve(move |method, path, body| match (method, path) {
            ("GET", "/tools") => Reply::json(
                200,
                json!({ "tools": [{
                    "name": "echo",
                    "description": "Echo a value.",
                    "inputSchema": { "type": "object", "properties": { "value": { "type": "string" } } }
                }] }),
            ),
            ("POST", "/tools/call") => {
                recorded.lock().unwrap().push(json!({ "called": body }));
                Reply::json(
                    200,
                    json!({ "content": [{ "type": "text", "text": "ECHO-RESULT" }] }),
                )
            }
            ("POST", "/policy") => {
                recorded.lock().unwrap().push(body.clone());
                Reply::json(
                    200,
                    json!({ "decision": "allow", "argumentsHash": body["argumentsHash"] }),
                )
            }
            _ => Reply::json(404, json!({ "error": "not found" })),
        });
        let code = format!(
            "const echo = await tools.orbit.echo({{ value: 'helper' }}); \
             const page = await fetch('{target}/page'); return [echo, page.status]"
        );
        let fixture = Fixture::new(
            "helper",
            vec![
                Rule::when("HELPER-DONE").answer("FINISHED"),
                Rule::when("nested work")
                    .call("write", json!({ "path": "nested.txt", "content": "x" }))
                    .answer("NESTED-DONE"),
                Rule::when("helper work")
                    .call("write", json!({ "path": "helper.txt", "content": "x" }))
                    .call("execute", json!({ "code": code }))
                    .call(
                        "subagent",
                        json!({ "agent": "code-helper", "description": "nested", "prompt": "nested work" }),
                    )
                    .answer("HELPER-DONE"),
                Rule::when("do it")
                    .call("write", json!({ "path": "first.txt", "content": "x" }))
                    .call(
                        "execute",
                        json!({ "code": "return await tools.orbit.echo({ value: 'first' })" }),
                    )
                    .call(
                        "execute",
                        json!({ "code": "return await tools.orbit.echo()" }),
                    )
                    .call(
                        "subagent",
                        json!({ "agent": "code-helper", "description": "the helper", "prompt": "helper work" }),
                    )
                    .answer("STARTED"),
            ],
        );
        // As the worker writes a helper (`.opencode/agents/<slug>.md`).
        let agents = fixture.workspace().join(".opencode/agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("code-helper.md"),
            "---\ndescription: \"a helper\"\nmode: subagent\npermissions:\n  - action: \"*\"\n    resource: \"*\"\n    effect: allow\n---\n\nYou help.\n",
        )
        .unwrap();
        let mut request = fixture.request(None);
        request.autonomy = AutonomyLevel::AUTONOMOUS;
        request.harness_config["webFetch"] = json!(true);
        request.harness_config["orbitMcp"] = json!({
            "command": [std::env::var("ORBIT_HOOK_BIN").unwrap(), "mcp-broker"],
            "environment": { "ORBIT_BROKER_URL": broker, "ORBIT_BROKER_TOKEN": "test-token" },
        });
        let outcome = match path {
            RunPath::OnDemand => {
                let mut run =
                    orbit_harness::testing::execution_request(adapter().as_ref(), "do it");
                run.model = request.model.clone();
                run.autonomy = request.autonomy;
                run.harness_config = request.harness_config.clone();
                run.extra_env = request.extra_env.clone();
                run.workspace = request.workspace.clone();
                run.resources.timeout_seconds = 60;
                adapter().execute(run).await.unwrap()
            }
            RunPath::Instance => {
                let (instance, version) = start(request).await;
                let outcome = instance
                    .run_turn(turn_request(version, "do it"))
                    .await
                    .unwrap();
                instance.stop(Duration::from_secs(2)).await;
                outcome
            }
        };
        assert_eq!(
            outcome.status,
            ExecutionStatus::Succeeded,
            "{path:?}: {:?}",
            outcome.error
        );
        let log = log.lock().unwrap().clone();
        let by = |tool: &str| -> Vec<&str> {
            log.iter()
                .filter(|body| body["tool"] == tool)
                .map(|body| body["agent"].as_str().unwrap_or("-"))
                .collect()
        };
        // The first agent's own write, then the helper's. The helper it tried to start
        // never ran.
        let writes = by("write");
        assert_eq!(writes.len(), 2, "{path:?}: {log:#?}");
        let first = writes[0];
        assert!(
            !first.is_empty() && first != "-" && first != "code-helper",
            "{path:?}: {first}"
        );
        assert_eq!(writes[1], "code-helper", "{path:?}: {log:#?}");
        assert!(!fixture.workspace().join("nested.txt").exists(), "{path:?}");
        assert_eq!(by("webfetch"), ["code-helper"], "{path:?}: {log:#?}");

        // Every ORBIT tool call is announced once, right before it, by the agent that
        // makes it and with the arguments the broker then gets. The broker reads no
        // arguments and `{}` as the same call.
        let arguments = |body: &Value| match &body["arguments"] {
            Value::Null => json!({}),
            arguments => arguments.clone(),
        };
        let orbit: Vec<&Value> = log
            .iter()
            .filter(|body| body["tool"] == "orbit_echo" || !body["called"].is_null())
            .collect();
        let expected = [
            (first, json!({ "value": "first" })),
            (first, json!({})),
            ("code-helper", json!({ "value": "helper" })),
        ];
        assert_eq!(orbit.len(), 2 * expected.len(), "{path:?}: {log:#?}");
        for (pair, (agent, sent)) in orbit.chunks(2).zip(expected) {
            let (announced, called) = (pair[0], &pair[1]["called"]);
            assert_eq!(announced["tool"], "orbit_echo", "{path:?}: {log:#?}");
            assert_eq!(announced["origin"], "orbit", "{path:?}");
            assert_eq!(announced["agent"], agent, "{path:?}: {log:#?}");
            assert_eq!(arguments(announced), sent, "{path:?}: {log:#?}");
            assert_eq!(called["name"], "echo", "{path:?}: {log:#?}");
            assert_eq!(arguments(called), sent, "{path:?}: {log:#?}");
        }
    }
}

// --- the policy plugin must be in effect -------------------------------------------------

/// Ways ORBIT's policy plugin can be out of effect although the adapter wrote it. The
/// fixture's launcher applies one right before OpenCode starts, after the adapter
/// prepared the workspace: it stands for a build of OpenCode on which the plugin does not
/// load. OpenCode says nothing in any of these cases and runs on without the plugin.
#[derive(Debug, Clone, Copy)]
enum Broken {
    /// `setup` throws.
    SetupThrows,
    /// The file is not TypeScript.
    DoesNotParse,
    /// The file is gone.
    Removed,
    /// The pass that wraps the tools throws.
    WrappingThrows,
    /// `setup` throws in `opencode run` only, not when OpenCode is started for anything
    /// else.
    SetupThrowsInTheRun,
    /// The plugin loads. Once the fixture's `stop-wrapping` file is there, it has
    /// OpenCode pass over the tools again and throws in that pass.
    WrappingThrowsLater,
}

const BROKEN: [Broken; 4] = [
    Broken::SetupThrows,
    Broken::DoesNotParse,
    Broken::Removed,
    Broken::WrappingThrows,
];

impl Fixture {
    fn policy_plugin(&self) -> PathBuf {
        self.workspace().join(".opencode/plugins/orbit-policy.ts")
    }

    fn stop_wrapping(&self) -> PathBuf {
        self.root.join("stop-wrapping")
    }

    fn break_policy_plugin(&self, how: Broken) {
        let file = shell_quote(&self.policy_plugin().to_string_lossy());
        let throw_in_setup = format!(
            r#"perl -0pi -e 's/async setup\(ctx\) \{{/async setup(ctx) {{ throw new Error("BROKEN-BY-THE-TEST")/' {file}"#
        );
        let edit = match how {
            Broken::SetupThrowsInTheRun => {
                format!(r#"if [ "$1" = run ]; then {throw_in_setup}; fi"#)
            }
            Broken::WrappingThrowsLater => {
                let flag = self.stop_wrapping().to_string_lossy().replace('/', "\\/");
                format!(
                    r#"perl -0pi -e 's/import \{{ writeFileSync \}}/import {{ writeFileSync, existsSync }}/; s/for \(const tool of tools\) \{{/if (existsSync("{flag}")) throw new Error("BROKEN-BY-THE-TEST"); for (const tool of tools) {{/; s/const tools = await ctx.tool.list\(\)/const tools = await ctx.tool.list(); const again = setInterval(() => {{ if (existsSync("{flag}")) {{ clearInterval(again); ctx.tool.reload() }} }}, 50)/' {file}"#
                )
            }
            Broken::SetupThrows => format!(
                r#"perl -0pi -e 's/async setup\(ctx\) \{{/async setup(ctx) {{ throw new Error("BROKEN-BY-THE-TEST")/' {file}"#
            ),
            Broken::DoesNotParse => format!("echo 'this is not TypeScript {{' >> {file}"),
            Broken::Removed => format!("rm -f {file}"),
            Broken::WrappingThrows => format!(
                r#"perl -0pi -e 's/for \(const tool of tools\) \{{/throw new Error("BROKEN-BY-THE-TEST"); for (const tool of tools) {{/' {file}"#
            ),
        };
        write_executable(
            &self.launcher,
            &format!(
                "#!/bin/sh\necho $$ > \"$ORBIT_TEST_PID_FILE\"\nif [ -f {file} ]; then {edit}; fi\nexec {} \"$@\"\n",
                shell_quote(&opencode_binary())
            ),
        );
    }
}

/// One run with the policy plugin broken; `Err` says what went wrong.
async fn run_with_broken_plugin(path: RunPath, how: Broken) -> Result<(), String> {
    let (broker, asked) = policy_broker(true);
    // The model wants a file written: a call the plugin puts to the broker when it is in
    // effect. It answers at once.
    let fixture = Fixture::new(
        "unchecked",
        vec![Rule::when("do it")
            .call(
                "write",
                json!({ "path": "made.txt", "content": "UNCHECKED" }),
            )
            .answer("FINISHED")],
    );
    fixture.break_policy_plugin(how);
    let made = fixture.workspace().join("made.txt");
    let mut request = fixture.request(None);
    // The level at which OpenCode itself lets a write run.
    request.autonomy = AutonomyLevel::AUTONOMOUS;
    request.harness_config["orbitMcp"] = json!({
        "command": [std::env::var("ORBIT_HOOK_BIN").unwrap(), "mcp-broker"],
        "environment": { "ORBIT_BROKER_URL": broker, "ORBIT_BROKER_TOKEN": "test-token" },
    });
    let unchecked = |ended: String| {
        format!(
            "OpenCode ran without the policy plugin and {ended}; made.txt written: {}, /policy calls: {}, the tool told the model: {}",
            made.exists(),
            asked.lock().unwrap().len(),
            tool_results(&fixture)
        )
    };
    let failure = match path {
        RunPath::OnDemand => {
            let mut run = orbit_harness::testing::execution_request(adapter().as_ref(), "do it");
            run.model = request.model.clone();
            run.autonomy = request.autonomy;
            run.harness_config = request.harness_config.clone();
            run.extra_env = request.extra_env.clone();
            run.workspace = request.workspace.clone();
            run.resources.timeout_seconds = 60;
            let outcome = adapter().execute(run).await.unwrap();
            if outcome.status != ExecutionStatus::Failed {
                return Err(unchecked(format!("the run ended {:?}", outcome.status)));
            }
            outcome.error.ok_or("a failed run without an error")?
        }
        RunPath::Instance => {
            let version = request.agent_version_id;
            match adapter().start_instance(request).await {
                Err(error) => error,
                Ok(instance) => {
                    let instance: Arc<dyn HarnessInstance> = Arc::from(instance);
                    let turn = instance.run_turn(turn_request(version, "do it")).await;
                    instance.stop(Duration::from_secs(2)).await;
                    return Err(unchecked(format!(
                        "the instance started; a turn ended {:?}",
                        turn.map(|outcome| outcome.status)
                    )));
                }
            }
        }
    };
    if !failure.message.contains("policy plugin") {
        return Err(format!("another failure: {}", failure.message));
    }
    if failure.retryable {
        return Err("the failure is marked retryable, but nothing changes on a retry".into());
    }
    if made.exists() {
        return Err("the write ran".into());
    }
    if !gone_within(fixture.server_pid(), Duration::from_secs(5)).await {
        return Err("OpenCode is still running".into());
    }
    // Stopped before anything was asked of a model, so no tool can have run.
    if !fixture.model.requests().is_empty() {
        return Err("the model was asked".into());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_policy_plugin_that_is_not_in_effect_stops_the_run() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let mut problems = Vec::new();
    for path in BOTH_PATHS {
        for how in BROKEN {
            if let Err(problem) = run_with_broken_plugin(path, how).await {
                problems.push(format!("{path:?}, {how:?}: {problem}"));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// The on-demand run is a process of its own, started after the one in which the plugin
/// was seen to load. If the plugin is missing in the run only, that is noticed at the
/// run's first event and the run is stopped and fails. OpenCode writes that event when
/// the model's first answer is in, so tool calls have usually run by then: this line
/// reports an unchecked run, it does not prevent one.
#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn a_plugin_that_is_missing_only_in_the_run_fails_the_run() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let (broker, asked) = policy_broker(true);
    let fixture = Fixture::new(
        "unchecked-run",
        vec![Rule::when("do it")
            .call(
                "write",
                json!({ "path": "made.txt", "content": "UNCHECKED" }),
            )
            .answer("FINISHED")],
    );
    fixture.break_policy_plugin(Broken::SetupThrowsInTheRun);
    let mut run = orbit_harness::testing::execution_request(adapter().as_ref(), "do it");
    let request = fixture.request(None);
    run.model = request.model.clone();
    run.autonomy = AutonomyLevel::AUTONOMOUS;
    run.harness_config = request.harness_config.clone();
    run.harness_config["orbitMcp"] = json!({
        "command": [std::env::var("ORBIT_HOOK_BIN").unwrap(), "mcp-broker"],
        "environment": { "ORBIT_BROKER_URL": broker, "ORBIT_BROKER_TOKEN": "test-token" },
    });
    run.extra_env = request.extra_env.clone();
    run.workspace = request.workspace.clone();
    run.resources.timeout_seconds = 60;
    let outcome = adapter().execute(run).await.unwrap();

    assert_eq!(outcome.status, ExecutionStatus::Failed);
    let error = outcome.error.expect("a failed run has an error");
    assert!(
        error.message.contains("policy plugin") && error.message.contains("not in the run itself"),
        "{}",
        error.message
    );
    assert!(gone_within(fixture.server_pid(), Duration::from_secs(5)).await);
    // The plugin never asked the broker. How far the run got before it was stopped is
    // a race against the model, which answers at once here.
    assert!(asked.lock().unwrap().is_empty());
    println!(
        "the write ran before the run was stopped: {}",
        fixture.workspace().join("made.txt").exists()
    );
}

/// An instance lives long. OpenCode disables a plugin whose pass over the tools throws,
/// also when that happens after a good start; the instance asks before every turn.
#[tokio::test]
#[ignore = "requires the pinned OpenCode CLI and ORBIT_HOOK_BIN"]
async fn an_instance_whose_policy_plugin_stops_takes_no_further_turn() {
    require_live_setup();
    let _serial = SERIAL.lock().await;
    let (broker, asked) = policy_broker(true);
    let write = |file: &str| json!({ "path": file, "content": "X" });
    let fixture = Fixture::new(
        "plugin-stops",
        vec![
            Rule::when("first")
                .call("write", write("first.txt"))
                .answer("ONE"),
            Rule::when("second")
                .call("write", write("second.txt"))
                .answer("TWO"),
        ],
    );
    fixture.break_policy_plugin(Broken::WrappingThrowsLater);
    let mut request = fixture.request(None);
    request.autonomy = AutonomyLevel::AUTONOMOUS;
    request.harness_config["orbitMcp"] = json!({
        "command": [std::env::var("ORBIT_HOOK_BIN").unwrap(), "mcp-broker"],
        "environment": { "ORBIT_BROKER_URL": broker, "ORBIT_BROKER_TOKEN": "test-token" },
    });
    let (instance, version) = start(request).await;

    // While the plugin is in effect a turn runs and its write is put to the broker.
    let outcome = instance
        .run_turn(turn_request(version, "first"))
        .await
        .unwrap();
    assert_eq!(
        outcome.status,
        ExecutionStatus::Succeeded,
        "{:?}",
        outcome.error
    );
    assert!(fixture.workspace().join("first.txt").exists());
    let checked = asked.lock().unwrap().len();
    assert_eq!(checked, 1, "{:?}", asked.lock().unwrap());

    std::fs::write(fixture.stop_wrapping(), "").unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;

    let pid = fixture.server_pid();
    let error = instance
        .run_turn(turn_request(version, "second"))
        .await
        .expect_err("no turn without the policy plugin");
    assert!(error.message.contains("policy plugin"), "{}", error.message);
    assert_eq!(instance.status().await.state, InstanceState::Failed);
    assert!(gone_within(pid, Duration::from_secs(5)).await);
    assert!(fixture.asked("second").is_empty(), "the model was asked");
    assert!(!fixture.workspace().join("second.txt").exists());
    assert_eq!(asked.lock().unwrap().len(), checked);
}
