//! Claude Code `PreToolUse` hook.
//!
//! Claude Code runs this as a short-lived child with the hook JSON on stdin. It forwards
//! the tool call to the execution's ORBIT broker `/policy` endpoint, which applies
//! autonomy, approval mode, tool policies and durable approvals. The hook is fail-closed:
//! any broker, protocol or configuration error denies the tool.
//!
//! Claude Code blocks a tool on a `deny` decision or on exit code 2; any other failing
//! exit is a non-blocking hook error and the tool call continues under the permission
//! mode, unless the hook entry sets `onFailure: "block"`. A failure here therefore exits
//! with [`BLOCK_EXIT_CODE`], never 1, and the adapter also writes `onFailure: "block"`
//! for the cases this process cannot answer (it cannot start, it crashes, it is
//! cancelled at its timeout). Source: Claude Code hooks reference, "Exit code output"
//! and "Block the action when a hook fails".

use std::io::Write;

use anyhow::{anyhow, Context};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;

/// The exit code Claude Code treats as "block this tool call" for `PreToolUse`.
const BLOCK_EXIT_CODE: i32 = 2;

/// The longest the hook waits for the broker, which holds the request open while a
/// person decides on an approval. The hook's `timeout` in the settings the Claude Code
/// adapter passes with `--settings` must be longer (`orbit_harness` sets it).
const POLICY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60 * 30);

/// How long the hook waits for Claude Code to finish writing its input.
const INPUT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Never returns an error: a hook that fails must still block the tool.
pub async fn run() -> anyhow::Result<()> {
    if let Err(error) = decide().await {
        // Claude Code shows stderr to the model as the reason for the block.
        eprintln!("ORBIT policy hook failed, tool denied: {error:#}");
        std::process::exit(BLOCK_EXIT_CODE);
    }
    Ok(())
}

async fn decide() -> anyhow::Result<()> {
    let broker_url = std::env::var("ORBIT_BROKER_URL")
        .context("ORBIT_BROKER_URL is required for the Claude Code policy hook")?;
    let token = std::env::var("ORBIT_BROKER_TOKEN")
        .context("ORBIT_BROKER_TOKEN is required for the Claude Code policy hook")?;

    // Bounded: a stdin that is never closed must end in a block here, not in Claude
    // Code cancelling the hook at its timeout.
    let mut input = String::new();
    tokio::time::timeout(INPUT_TIMEOUT, tokio::io::stdin().read_to_string(&mut input))
        .await
        .map_err(|_| anyhow!("the Claude Code hook input did not end"))?
        .context("could not read the Claude Code hook input")?;
    let request: Value =
        serde_json::from_str(&input).context("Claude Code hook input is not JSON")?;
    let tool = request
        .get("tool_name")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .context("Claude Code hook input has no tool_name")?;
    let arguments = request
        .get("tool_input")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let origin = tool.starts_with("mcp__orbit__").then_some("orbit");

    // The broker listens on loopback. A proxy set for the harness's own traffic must not
    // receive the broker token or the tool arguments.
    let client = orbit_security::client_builder_with_custom_ca(POLICY_TIMEOUT)
        .no_proxy()
        .build()
        .context("could not build the HTTP client for the policy broker")?;
    let response = client
        .post(format!("{}/policy", broker_url.trim_end_matches('/')))
        .bearer_auth(token)
        .json(&json!({
            "tool": tool,
            "arguments": arguments,
            "origin": origin,
        }))
        .send()
        .await
        .map_err(|error| anyhow!("ORBIT policy broker is unavailable: {error}"))?;
    let status = response.status();
    let body: Value = response
        .json()
        .await
        .unwrap_or_else(|_| json!({ "decision": "deny", "reason": "invalid broker response" }));
    // The broker answers 200 only when the call may run: `allow`, or `require_approval`
    // once a person has approved it (the broker holds the request open until then, and
    // answers 403 for a rejected or expired approval). The same status rule the OpenCode
    // and Pi hooks follow, plus a check on the decision itself.
    let decision = body.get("decision").and_then(Value::as_str);
    let may_run = status.is_success() && matches!(decision, Some("allow" | "require_approval"));
    if !may_run {
        let reason = body
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("ORBIT policy denied this tool");
        write_decision("deny", reason)?;
        return Ok(());
    }
    let reason = if decision == Some("require_approval") {
        "approved in ORBIT"
    } else {
        body.get("reason")
            .and_then(Value::as_str)
            .unwrap_or("allowed by ORBIT policy")
    };
    write_decision("allow", reason)
}

fn write_decision(decision: &str, reason: &str) -> anyhow::Result<()> {
    let body = json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": decision,
            "permissionDecisionReason": reason,
        }
    });
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &body)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}
