//! Claude Code `PreToolUse` hook.
//!
//! Claude Code runs this as a short-lived child with the hook JSON on stdin. It forwards
//! the tool call to the execution's ORBIT broker `/policy` endpoint, which applies
//! autonomy, approval mode, tool policies and durable approvals. The hook is fail-closed:
//! any broker, protocol or configuration error denies the tool.

use std::io::Write;

use anyhow::{anyhow, Context};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

pub async fn run() -> anyhow::Result<()> {
    let broker_url = std::env::var("ORBIT_BROKER_URL")
        .context("ORBIT_BROKER_URL is required for the Claude Code policy hook")?;
    let token = std::env::var("ORBIT_BROKER_TOKEN")
        .context("ORBIT_BROKER_TOKEN is required for the Claude Code policy hook")?;

    let mut input = String::new();
    BufReader::new(tokio::io::stdin())
        .read_line(&mut input)
        .await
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

    let response = orbit_security::client_with_custom_ca(std::time::Duration::from_secs(60 * 30))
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
    if !status.is_success() || body.get("decision").and_then(Value::as_str) != Some("allow") {
        let reason = body
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("ORBIT policy denied this tool");
        write_decision("deny", reason)?;
        return Ok(());
    }
    write_decision(
        "allow",
        body.get("reason")
            .and_then(Value::as_str)
            .unwrap_or("allowed by ORBIT policy"),
    )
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
