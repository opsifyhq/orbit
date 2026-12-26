//! End-to-end tests for `orbit-mcp`: the stdio binary and the HTTP router, both against a
//! stub ORBIT API that records what it receives.

use std::process::Stdio;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::{Json, Router};
use orbit_mcp::{Config, Mode, Server};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tower::ServiceExt;

const AGENT: &str = "0199a1b2-0000-7000-8000-000000000001";

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    uri: String,
    authorization: Option<String>,
    idempotency_key: Option<String>,
    user_agent: Option<String>,
    body: Value,
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// A stub API: answers every request with a small JSON object, except a 403 envelope for
/// `/api/v1/agents/forbidden-probe` style paths (none of the tools can reach those).
async fn stub_api() -> (String, Log) {
    let log: Log = Arc::default();
    async fn any(
        State(log): State<Log>,
        method: Method,
        uri: Uri,
        headers: HeaderMap,
        body: axum::body::Bytes,
    ) -> impl IntoResponse {
        let header = |name: &str| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
        };
        log.lock().unwrap().push(Seen {
            method: method.to_string(),
            uri: uri.to_string(),
            authorization: header("authorization"),
            idempotency_key: header("idempotency-key"),
            user_agent: header("user-agent"),
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        });
        if header("authorization").as_deref() == Some("Bearer denied") {
            return (
                StatusCode::FORBIDDEN,
                Json(
                    json!({ "error": { "code": "forbidden", "message": "missing executions:create", "details": null, "requestId": "req-9" } }),
                ),
            );
        }
        if header("authorization").as_deref() == Some("Bearer broken") {
            return (StatusCode::BAD_GATEWAY, Json(json!({})));
        }
        (
            StatusCode::ACCEPTED,
            Json(json!({ "id": "0199a1b2-0000-7000-8000-0000000000ee", "status": "queued" })),
        )
    }
    let app = Router::new().fallback(any).with_state(log.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, log)
}

struct McpProcess {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
}

impl McpProcess {
    fn spawn(api_url: &str, mode: &str, token: &str) -> Self {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
            .env("ORBIT_API_URL", api_url)
            .env("ORBIT_API_TOKEN", token)
            .env("ORBIT_MCP_MODE", mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn orbit-mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            stdin,
            stdout,
        }
    }

    async fn send(&mut self, message: Value) {
        self.stdin
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn request(&mut self, message: Value) -> Value {
        self.send(message).await;
        let line =
            tokio::time::timeout(std::time::Duration::from_secs(10), self.stdout.next_line())
                .await
                .expect("reply in time")
                .unwrap()
                .expect("a reply line");
        serde_json::from_str(&line).unwrap()
    }
}

fn call(id: u64, name: &str, arguments: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } })
}

fn text(reply: &Value) -> Value {
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

#[tokio::test]
async fn stdio_read_only_session() {
    let (url, log) = stub_api().await;
    let mut mcp = McpProcess::spawn(&url, "read-only", "orbit_sk_test");

    let init = mcp
        .request(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } }))
        .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "orbit-mcp");

    // A notification gets no reply; the next reply belongs to the next request.
    mcp.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .await;
    let list = mcp
        .request(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
        .await;
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 9, "{names:?}");
    assert!(!names.contains(&"executions_start"));

    // Write tools are refused, and nothing reaches the API.
    let refused = mcp
        .request(call(
            3,
            "executions_start",
            json!({ "agentId": AGENT, "task": "x" }),
        ))
        .await;
    assert_eq!(refused["result"]["isError"], true);
    assert!(log.lock().unwrap().is_empty());

    let listed = mcp
        .request(call(4, "agents_list", json!({ "q": "ops" })))
        .await;
    assert_eq!(listed["result"]["isError"], false);
    let seen = log.lock().unwrap().last().cloned().unwrap();
    assert_eq!(seen.method, "GET");
    assert_eq!(seen.uri, "/api/v1/agents?limit=20&q=ops");
    assert_eq!(seen.authorization.as_deref(), Some("Bearer orbit_sk_test"));
    assert!(seen.user_agent.unwrap().starts_with("orbit-mcp/"));

    // Garbage gets a parse error instead of silence.
    mcp.stdin.write_all(b"{not json\n").await.unwrap();
    let line = mcp.stdout.next_line().await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["error"]["code"],
        -32700
    );

    drop(mcp.stdin);
    let status = mcp.child.wait().await.unwrap();
    assert!(status.success());
}

#[tokio::test]
async fn stdio_operator_starts_and_cancels() {
    let (url, log) = stub_api().await;
    let mut mcp = McpProcess::spawn(&url, "operator", "orbit_sk_ops");
    mcp.request(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05" } }))
        .await;

    let started = mcp
        .request(call(
            2,
            "executions_start",
            json!({ "agentId": AGENT, "task": "summarise", "idempotencyKey": "retry-1" }),
        ))
        .await;
    assert_eq!(started["result"]["isError"], false, "{started}");
    let result = text(&started);
    assert_eq!(result["idempotencyKey"], "retry-1");
    assert_eq!(result["execution"]["status"], "queued");
    let seen = log.lock().unwrap().last().cloned().unwrap();
    assert_eq!(seen.method, "POST");
    assert_eq!(seen.uri, format!("/api/v1/agents/{AGENT}/executions"));
    assert_eq!(seen.idempotency_key.as_deref(), Some("retry-1"));
    assert_eq!(seen.body, json!({ "task": "summarise" }));

    let cancelled = mcp
        .request(call(
            3,
            "executions_cancel",
            json!({ "executionId": AGENT }),
        ))
        .await;
    assert_eq!(cancelled["result"]["isError"], false);
    let seen = log.lock().unwrap().last().cloned().unwrap();
    assert_eq!(seen.uri, format!("/api/v1/executions/{AGENT}/cancel"));
}

#[tokio::test]
async fn api_errors_reach_the_client_as_tool_errors() {
    let (url, _log) = stub_api().await;
    let mut mcp = McpProcess::spawn(&url, "operator", "denied");
    let reply = mcp
        .request(call(
            1,
            "executions_start",
            json!({ "agentId": AGENT, "task": "x" }),
        ))
        .await;
    assert_eq!(reply["result"]["isError"], true);
    assert_eq!(
        reply["result"]["content"][0]["text"],
        "ORBIT API returned HTTP 403 (forbidden): missing executions:create [requestId req-9]"
    );
}

/// The client did not choose the key, so a failure that leaves the start open names it.
#[tokio::test]
async fn an_unclear_start_names_the_key_to_retry_with() {
    let (url, log) = stub_api().await;
    let mut mcp = McpProcess::spawn(&url, "operator", "broken");
    for (tool, args) in [
        ("executions_start", json!({ "agentId": AGENT, "task": "x" })),
        ("team_runs_start", json!({ "teamId": AGENT })),
    ] {
        let reply = mcp.request(call(1, tool, args)).await;
        assert_eq!(reply["result"]["isError"], true);
        let sent = log.lock().unwrap().last().cloned().unwrap();
        let key = sent.idempotency_key.unwrap();
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.ends_with(&format!("idempotencyKey {key}")), "{text}");
    }
}

fn http_server(url: &str, mode: Mode) -> Router {
    orbit_mcp::http::router(
        Server::new(Config {
            api_url: url.to_string(),
            mode,
            max_output_bytes: orbit_mcp::DEFAULT_MAX_OUTPUT_BYTES,
        }),
        vec!["http://localhost:6274".to_string()],
    )
}

fn post(body: Value, headers: &[(&str, &str)]) -> Request<Body> {
    let mut builder = Request::post("/mcp").header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test]
async fn http_requires_a_bearer_and_forwards_it() {
    let (url, log) = stub_api().await;
    let app = http_server(&url, Mode::ReadOnly);
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });

    let response = app.clone().oneshot(post(list.clone(), &[])).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(response.headers().contains_key("www-authenticate"));

    let response = app
        .clone()
        .oneshot(post(list, &[("authorization", "Bearer orbit_sk_a")]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        json_body(response).await["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        9
    );

    let response = app
        .clone()
        .oneshot(post(
            call(2, "team_runs_list", json!({})),
            &[
                ("authorization", "Bearer orbit_sk_b"),
                ("mcp-protocol-version", "2025-06-18"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = log.lock().unwrap().last().cloned().unwrap();
    assert_eq!(seen.authorization.as_deref(), Some("Bearer orbit_sk_b"));
    assert_eq!(seen.uri, "/api/v1/team-runs?limit=20");
}

#[tokio::test]
async fn http_checks_origin_version_notifications_and_methods() {
    let (url, _log) = stub_api().await;
    let app = http_server(&url, Mode::ReadOnly);
    let auth = ("authorization", "Bearer orbit_sk_a");
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });

    let response = app
        .clone()
        .oneshot(post(
            ping.clone(),
            &[auth, ("origin", "https://evil.example")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(post(
            ping.clone(),
            &[auth, ("origin", "http://localhost:6274")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(post(
            ping.clone(),
            &[auth, ("mcp-protocol-version", "1999-01-01")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = app
        .clone()
        .oneshot(post(
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            &[auth],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    // Batches (2025-03-26) get one reply per request; notifications in them get none.
    let response = app
        .clone()
        .oneshot(post(
            json!([ping, { "jsonrpc": "2.0", "method": "notifications/initialized" }, { "jsonrpc": "2.0", "id": 2, "method": "tools/list" }]),
            &[auth],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let replies = json_body(response).await;
    assert_eq!(replies.as_array().unwrap().len(), 2);
    assert_eq!(replies[1]["id"], 2);

    let response = app
        .clone()
        .oneshot(Request::get("/mcp").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}

/// Every tool calls an operation that exists in the published OpenAPI document, so the
/// hand-written tool table cannot drift from the API unnoticed.
#[test]
fn every_tool_maps_to_an_openapi_operation() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../packages/api-client/openapi.json"
    );
    let document: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for spec in orbit_mcp::tool_specs() {
        let (method, template) = spec.api;
        let method = match method {
            orbit_mcp::Method::Get => "get",
            orbit_mcp::Method::Post => "post",
        };
        let operation = &document["paths"][template][method];
        assert!(
            operation.is_object(),
            "{}: {method} {template} is not in openapi.json",
            spec.name
        );
        // Query arguments the tool sends must be parameters of that operation.
        let parameters: Vec<&str> = operation["parameters"]
            .as_array()
            .map(|list| list.iter().filter_map(|p| p["name"].as_str()).collect())
            .unwrap_or_default();
        let schema = (spec.input_schema)();
        for name in schema["properties"].as_object().unwrap().keys() {
            let is_path_or_body = name.ends_with("Id") && template.contains('{')
                || ["task", "name", "payload", "idempotencyKey"].contains(&name.as_str());
            if method == "get" && !is_path_or_body {
                assert!(
                    parameters.contains(&name.as_str()),
                    "{}: query argument {name} is not a parameter of {template}",
                    spec.name
                );
            }
        }
    }
}
