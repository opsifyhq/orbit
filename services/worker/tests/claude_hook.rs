//! The `claude-hook` subcommand is Claude Code's `PreToolUse` hook (#41).
//!
//! Claude Code blocks a tool only on a `deny` decision or on exit code 2. Any other
//! non-zero exit is a non-blocking hook error: the tool call continues under the
//! permission mode. These tests run the real binary and assert that every outcome other
//! than an explicit broker `allow` blocks the tool in one of those two ways.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;

const TOKEN: &str = "hook-test-token";

struct Seen {
    authorization: Option<String>,
    body: serde_json::Value,
}

/// A one-request broker: answers `POST /policy` with `status` and `body`, and reports
/// what the hook sent.
fn broker(status: u16, body: &'static str) -> (String, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert!(
            request_line.starts_with("POST /policy "),
            "unexpected request: {request_line}"
        );
        let mut length = 0usize;
        let mut authorization = None;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                match name.to_ascii_lowercase().as_str() {
                    "content-length" => length = value.trim().parse().unwrap(),
                    "authorization" => authorization = Some(value.trim().to_string()),
                    _ => {}
                }
            }
        }
        let mut raw = vec![0u8; length];
        reader.read_exact(&mut raw).unwrap();
        let _ = sender.send(Seen {
            authorization,
            body: serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null),
        });
        let _ = write!(
            stream,
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
    });
    (url, receiver)
}

fn run_hook(url: Option<&str>, token: Option<&str>, input: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_orbit-worker"));
    command
        .arg("claude-hook")
        .env_remove("ORBIT_BROKER_URL")
        .env_remove("ORBIT_BROKER_TOKEN")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .env("NO_PROXY", "127.0.0.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(url) = url {
        command.env("ORBIT_BROKER_URL", url);
    }
    if let Some(token) = token {
        command.env("ORBIT_BROKER_TOKEN", token);
    }
    let mut child = command.spawn().expect("run orbit-worker claude-hook");
    // A hook that decides before it reads its input (missing configuration) may exit
    // first and close the pipe. That is a decision, not a failed test: the exit code and
    // output below are what Claude Code acts on. Any other write error still fails.
    match child.stdin.take().unwrap().write_all(input.as_bytes()) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {}
        Err(error) => panic!("write hook input: {error}"),
    }
    child.wait_with_output().expect("hook output")
}

/// The decision Claude Code reads from the hook's stdout, if it wrote one.
fn decision(output: &Output) -> Option<(String, String)> {
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let hook = value.get("hookSpecificOutput")?;
    assert_eq!(hook["hookEventName"], "PreToolUse");
    Some((
        hook["permissionDecision"].as_str()?.to_string(),
        hook["permissionDecisionReason"].as_str()?.to_string(),
    ))
}

/// True when Claude Code would not run the tool: an explicit deny, or exit code 2.
fn blocks(output: &Output) -> bool {
    match decision(output) {
        Some((decision, _)) => output.status.success() && decision == "deny",
        None => output.status.code() == Some(2),
    }
}

const BASH: &str =
    r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}"#;

#[test]
fn an_allowed_tool_is_allowed_and_the_call_reaches_the_broker() {
    let (url, seen) = broker(200, r#"{"decision":"allow","reason":"allowed by rule"}"#);
    let output = run_hook(Some(&url), Some(TOKEN), BASH);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        decision(&output),
        Some(("allow".into(), "allowed by rule".into()))
    );
    let seen = seen.recv().unwrap();
    assert_eq!(
        seen.authorization.as_deref(),
        Some("Bearer hook-test-token")
    );
    assert_eq!(seen.body["tool"], "Bash");
    assert_eq!(seen.body["arguments"]["command"], "ls");
    // A native tool never claims to come from the ORBIT MCP server.
    assert!(seen.body["origin"].is_null());
}

#[test]
fn an_orbit_mcp_tool_is_sent_with_its_origin() {
    let (url, seen) = broker(200, r#"{"decision":"allow"}"#);
    let input = r#"{"tool_name":"mcp__orbit__github_issues_list","tool_input":{}}"#;
    let output = run_hook(Some(&url), Some(TOKEN), input);
    assert_eq!(decision(&output).unwrap().0, "allow");
    assert_eq!(seen.recv().unwrap().body["origin"], "orbit");
}

#[test]
fn hook_input_may_span_several_lines() {
    let (url, seen) = broker(200, r#"{"decision":"allow"}"#);
    let input =
        "{\n  \"tool_name\": \"Read\",\n  \"tool_input\": { \"file_path\": \"a.txt\" }\n}\n";
    let output = run_hook(Some(&url), Some(TOKEN), input);
    assert_eq!(decision(&output).unwrap().0, "allow", "{output:?}");
    assert_eq!(seen.recv().unwrap().body["arguments"]["file_path"], "a.txt");
}

#[test]
fn a_denied_tool_is_denied_with_the_broker_reason() {
    let (url, _seen) = broker(
        403,
        r#"{"decision":"deny","reason":"autonomy L1 forbids bash"}"#,
    );
    let output = run_hook(Some(&url), Some(TOKEN), BASH);
    assert!(blocks(&output), "{output:?}");
    assert_eq!(
        decision(&output),
        Some(("deny".into(), "autonomy L1 forbids bash".into()))
    );
}

/// A call that needed an approval: the broker holds the request until a person decides
/// and then answers 200 with the decision it had made, `require_approval`. That is a go
/// (found with the real CLI against the real broker: the hook used to deny it).
#[test]
fn an_approved_call_runs() {
    let (url, _seen) = broker(
        200,
        r#"{"decision":"require_approval","reason":"writes need approval at level 3"}"#,
    );
    let output = run_hook(Some(&url), Some(TOKEN), BASH);
    assert_eq!(
        decision(&output),
        Some(("allow".to_string(), "approved in ORBIT".to_string())),
        "{output:?}"
    );
}

/// A rejected or expired approval, and anything else that is not a go from the broker, is
/// a deny: the hook never passes `ask` on to Claude Code's own prompt.
#[test]
fn any_answer_that_is_not_a_go_is_a_deny() {
    for (status, body) in [
        (200, r#"{"decision":"ask","reason":"needs approval"}"#),
        (200, r#"{"decision":"approval_required"}"#),
        (
            403,
            r#"{"decision":"require_approval","reason":"request rejected"}"#,
        ),
        (
            403,
            r#"{"decision":"deny","reason":"capability requires approval; request expired"}"#,
        ),
        (200, r#"{}"#),
        (200, r#"not json"#),
        (200, r#"{"decision":"Allow"}"#),
        (401, r#"{"error":"unauthorized"}"#),
        (500, r#"{"decision":"allow"}"#),
        (503, r#""#),
    ] {
        let (url, _seen) = broker(status, body);
        let output = run_hook(Some(&url), Some(TOKEN), BASH);
        assert!(blocks(&output), "{status} {body}: {output:?}");
    }
}

#[test]
fn an_unreachable_broker_blocks_the_tool() {
    // Bound and dropped: nothing listens on the port.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let output = run_hook(Some(&format!("http://127.0.0.1:{port}")), Some(TOKEN), BASH);
    assert!(blocks(&output), "{output:?}");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("tool denied"), "{stderr}");
    assert!(!stderr.contains(TOKEN), "the broker token is in stderr");
}

#[test]
fn a_missing_broker_configuration_blocks_the_tool() {
    let output = run_hook(None, Some(TOKEN), BASH);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let output = run_hook(Some("http://127.0.0.1:9"), None, BASH);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}

#[test]
fn unreadable_hook_input_blocks_the_tool() {
    for input in [
        "",
        "not json",
        r#"{"tool_input":{}}"#,
        r#"{"tool_name":" "}"#,
    ] {
        let output = run_hook(Some("http://127.0.0.1:9"), Some(TOKEN), input);
        assert_eq!(output.status.code(), Some(2), "{input:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{input:?}: {output:?}");
    }
}

/// A stand-in HTTP proxy: reports each connection and refuses it.
fn proxy() -> (String, mpsc::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let _ = sender.send(());
            let _ = stream.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        }
    });
    (url, receiver)
}

/// The broker is on loopback. A proxy configured for the harness's own traffic must
/// never see the policy request, which carries the execution's broker token and the
/// tool arguments.
#[test]
fn the_policy_request_never_goes_through_a_proxy() {
    let (url, seen) = broker(200, r#"{"decision":"allow","reason":"allowed by rule"}"#);
    let (proxy, proxied) = proxy();
    let mut command = Command::new(env!("CARGO_BIN_EXE_orbit-worker"));
    command
        .arg("claude-hook")
        .env("ORBIT_BROKER_URL", &url)
        .env("ORBIT_BROKER_TOKEN", TOKEN)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        command.env(name, &proxy);
    }
    let mut child = command.spawn().expect("run orbit-worker claude-hook");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(BASH.as_bytes())
        .expect("write hook input");
    let output = child.wait_with_output().expect("hook output");
    assert!(
        proxied.try_recv().is_err(),
        "the proxy saw the policy request"
    );
    assert_eq!(
        decision(&output),
        Some(("allow".into(), "allowed by rule".into())),
        "{output:?}"
    );
    assert_eq!(
        seen.recv().unwrap().authorization.as_deref(),
        Some("Bearer hook-test-token")
    );
}
