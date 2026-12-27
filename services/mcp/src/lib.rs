//! Optional control-plane MCP server for ORBIT.
//!
//! This is intentionally not the worker tool broker (`orbit-worker mcp-broker`). It exposes
//! a small set of ORBIT API calls as MCP tools so a desktop or IDE client can inspect
//! agents, teams, executions and team runs and, in operator mode, start and cancel runs.
//!
//! Every tool is one call to the public HTTP API with the caller's own bearer token, so
//! the API's permission, access, autonomy, approval, quota and audit rules apply
//! unchanged. The server holds no credentials of its own and adds no execution path.

pub mod http;

use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Map, Value};

/// Protocol revisions this server implements, newest first. The 2026-07-28 revision drops
/// the `initialize` handshake and is not implemented yet.
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] =
    ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Default cap on the text a tool returns, in bytes.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Which tools are offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Inspection only. Write tools are not listed and are refused when called.
    ReadOnly,
    /// Adds starting and cancelling executions and team runs. The API token's scopes
    /// still decide what the caller may do.
    Operator,
}

impl Mode {
    pub fn parse(value: &str) -> anyhow::Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "read-only" | "readonly" | "read_only" => Ok(Self::ReadOnly),
            "operator" => Ok(Self::Operator),
            other => bail!("unknown ORBIT_MCP_MODE '{other}'; expected read-only or operator"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::Operator => "operator",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    /// ORBIT base URL without a trailing slash, for example `https://orbit.example.com`.
    pub api_url: String,
    pub mode: Mode,
    pub max_output_bytes: usize,
}

impl Config {
    /// Reads `ORBIT_API_URL`, `ORBIT_MCP_MODE` and `ORBIT_MCP_MAX_OUTPUT_BYTES`.
    pub fn from_env() -> anyhow::Result<Self> {
        let api_url =
            std::env::var("ORBIT_API_URL").unwrap_or_else(|_| "http://localhost:8080".to_string());
        let mode = Mode::parse(&std::env::var("ORBIT_MCP_MODE").unwrap_or_default())?;
        let max_output_bytes = match std::env::var("ORBIT_MCP_MAX_OUTPUT_BYTES") {
            Ok(value) => value
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|bytes| (4 * 1024..=1024 * 1024).contains(bytes))
                .context("ORBIT_MCP_MAX_OUTPUT_BYTES must be between 4096 and 1048576")?,
            Err(_) => DEFAULT_MAX_OUTPUT_BYTES,
        };
        Ok(Self {
            api_url: api_url.trim_end_matches('/').to_string(),
            mode,
            max_output_bytes,
        })
    }
}

/// Handles MCP JSON-RPC messages for one transport. The bearer token is passed per
/// request so the HTTP transport can forward each caller's own token.
#[derive(Clone)]
pub struct Server {
    config: Config,
    client: reqwest::Client,
}

impl Server {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            client: orbit_security::client_with_custom_ca(Duration::from_secs(30)),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Answers one JSON-RPC message. Returns `None` for notifications and responses,
    /// which get no reply.
    pub async fn handle(&self, message: &Value, token: &str) -> Option<Value> {
        let Some(object) = message.as_object() else {
            return Some(rpc_error(Value::Null, -32600, "Invalid Request"));
        };
        let id = object.get("id").cloned();
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            // A response from the client (we send no requests) or garbage without an id.
            return id.map(|id| rpc_error(id, -32600, "Invalid Request"));
        };
        let id = id?; // notifications (`notifications/initialized`, ...) need no reply
        let params = object.get("params").cloned().unwrap_or(Value::Null);
        Some(match method {
            "initialize" => rpc_ok(id, self.initialize(&params)),
            "ping" => rpc_ok(id, json!({})),
            "tools/list" => rpc_ok(id, json!({ "tools": tools(self.config.mode) })),
            "tools/call" => rpc_ok(id, self.call_tool(&params, token).await),
            _ => rpc_error(id, -32601, "Method not found"),
        })
    }

    /// Answers a single message or a JSON-RPC batch (the 2025-03-26 revision requires
    /// receivers to accept batches). Returns `None` when nothing needs a reply.
    pub async fn handle_any(&self, message: &Value, token: &str) -> Option<Value> {
        let Some(batch) = message.as_array() else {
            return self.handle(message, token).await;
        };
        if batch.is_empty() {
            return Some(rpc_error(Value::Null, -32600, "Invalid Request"));
        }
        let mut replies = Vec::new();
        for item in batch {
            if let Some(reply) = self.handle(item, token).await {
                replies.push(reply);
            }
        }
        (!replies.is_empty()).then_some(Value::Array(replies))
    }

    fn initialize(&self, params: &Value) -> Value {
        let requested = params.get("protocolVersion").and_then(Value::as_str);
        json!({
            "protocolVersion": negotiate_version(requested),
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "orbit-mcp", "version": env!("CARGO_PKG_VERSION") },
            "instructions": format!(
                "ORBIT control plane ({} mode). Runs are asynchronous: a start tool returns an id; \
                 poll executions_get / executions_events or team_runs_get for progress.",
                self.config.mode.as_str()
            ),
        })
    }

    /// `tools/call`. Tool failures are results with `isError`, so the model sees them.
    async fn call_tool(&self, params: &Value, token: &str) -> Value {
        match self.run_tool(params, token).await {
            Ok(value) => tool_result(self.bounded(value), false),
            Err(error) => tool_result(format!("{error:#}"), true),
        }
    }

    async fn run_tool(&self, params: &Value, token: &str) -> anyhow::Result<Value> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("tool name is required"))?;
        let args = match params.get("arguments") {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(Value::Object(map)) => Value::Object(map.clone()),
            Some(_) => bail!("tool arguments must be an object"),
        };
        let Some(spec) = find_tool(name) else {
            bail!("unknown tool '{name}'");
        };
        if spec.write && self.config.mode != Mode::Operator {
            bail!("'{name}' needs operator mode; this server runs read-only (ORBIT_MCP_MODE)");
        }
        let request = (spec.build)(&args)?;
        let body = self.send(&request, token).await?;
        Ok(match spec.name {
            "executions_start" => json!({
                "execution": body,
                "idempotencyKey": request.idempotency_key,
                "next": "The run is queued. Poll executions_get (status) and executions_events (timeline). \
                         Call executions_start again with the same idempotencyKey to retry safely.",
            }),
            "team_runs_start" => json!({
                "teamRun": body,
                "idempotencyKey": request.idempotency_key,
                "next": "The team run has started. Poll team_runs_get for its steps and status. \
                         Call team_runs_start again with the same idempotencyKey to retry safely.",
            }),
            _ => body,
        })
    }

    async fn send(&self, request: &ApiRequest, token: &str) -> anyhow::Result<Value> {
        let url = format!("{}{}", self.config.api_url, request.path);
        let mut builder = match request.method {
            Method::Get => self.client.get(url),
            Method::Post => self.client.post(url),
        };
        builder = builder
            .bearer_auth(token)
            .header(
                reqwest::header::USER_AGENT,
                concat!("orbit-mcp/", env!("CARGO_PKG_VERSION")),
            )
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(key) = &request.idempotency_key {
            builder = builder.header("Idempotency-Key", key);
        }
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        // Without a clear answer the run may have started, and the caller may not know the
        // key when it was generated here. A 4xx started nothing.
        let retry = match &request.idempotency_key {
            Some(key) => format!(
                ". It may have been started: to retry safely, call again with idempotencyKey {key}"
            ),
            None => String::new(),
        };
        let response = builder
            .send()
            .await
            .map_err(|error| anyhow!("ORBIT API request failed: {}{retry}", error.without_url()))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if status.is_client_error() {
            return Err(anyhow!(api_error_message(status, &text)));
        }
        if !status.is_success() {
            return Err(anyhow!("{}{retry}", api_error_message(status, &text)));
        }
        if text.trim().is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_str(&text)
            .with_context(|| format!("ORBIT API returned a response that is not JSON{retry}"))
    }

    /// Serializes a tool result within the output cap. A page that does not fit is cut to
    /// the items that do, and the next cursor is dropped so a client cannot skip the cut
    /// items; the result says which `limit` pages without gaps.
    fn bounded(&self, value: Value) -> String {
        let max = self.config.max_output_bytes;
        let text = value.to_string();
        if text.len() <= max {
            return text;
        }
        if let Some(text) = shrink_page(&value, max) {
            return text;
        }
        // A single large record (a long result or log line): shorten its long strings,
        // longest allowance first, and say so.
        for limit in [8192, 2048, 512, 128] {
            let mut shortened = value.clone();
            let cut = shorten_strings(&mut shortened, limit);
            let note = json!({
                "stringsShortened": cut,
                "maxStringChars": limit,
                "message": "Long text fields were shortened to fit this response. Read the run in \
                            ORBIT for the full text, or narrow the request.",
            });
            if let Some(map) = shortened.as_object_mut() {
                map.insert("truncated".into(), note.clone());
            }
            let text = shortened.to_string();
            if text.len() <= max {
                return text;
            }
            if let Some(text) = shrink_page(&shortened, max) {
                return text;
            }
        }
        json!({
            "truncated": true,
            "bytes": text.len(),
            "maxBytes": max,
            "message": "The result is larger than this server returns. Ask for less: use a smaller \
                        limit, a filter, or read a single item.",
        })
        .to_string()
    }
}

/// Shortens every string longer than `limit` characters in place; returns how many.
fn shorten_strings(value: &mut Value, limit: usize) -> usize {
    match value {
        Value::String(text) if text.chars().count() > limit => {
            let total = text.chars().count();
            let kept: String = text.chars().take(limit).collect();
            *text = format!("{kept}… [{} more characters]", total - limit);
            1
        }
        Value::Array(items) => items
            .iter_mut()
            .map(|item| shorten_strings(item, limit))
            .sum(),
        Value::Object(map) => map
            .values_mut()
            .map(|item| shorten_strings(item, limit))
            .sum(),
        _ => 0,
    }
}

fn shrink_page(value: &Value, max: usize) -> Option<String> {
    let items = value.get("items")?.as_array()?;
    let total = items.len();
    let mut keep = total;
    // At least one item must fit; otherwise the caller shortens fields instead, so a
    // client is never told to retry with a limit that cannot work.
    while keep > 1 {
        keep /= 2;
        let mut page = value.clone();
        let map = page.as_object_mut()?;
        map.insert("items".into(), Value::Array(items[..keep].to_vec()));
        map.remove("nextCursor");
        map.insert(
            "truncated".into(),
            json!({
                "returnedItems": keep,
                "pageItems": total,
                "message": format!(
                    "Only the first {keep} items fit in this response, so the cursor was removed. \
                     Repeat the call with limit={} to page through without gaps.",
                    keep.max(1)
                ),
            }),
        );
        let text = page.to_string();
        if text.len() <= max {
            return Some(text);
        }
    }
    None
}

/// Reduces an API error to the envelope's code, message and request id. The raw body
/// is not passed on.
fn api_error_message(status: reqwest::StatusCode, body: &str) -> String {
    let envelope = serde_json::from_str::<Value>(body).ok();
    let error = envelope.as_ref().and_then(|value| value.get("error"));
    let field = |key: &str| {
        error
            .and_then(|error| error.get(key))
            .and_then(Value::as_str)
            .map(|text| text.chars().take(500).collect::<String>())
    };
    let mut message = format!("ORBIT API returned HTTP {}", status.as_u16());
    if let Some(code) = field("code") {
        message.push_str(&format!(" ({code})"));
    }
    match field("message") {
        Some(text) => message.push_str(&format!(": {text}")),
        None => {
            if let Some(reason) = status.canonical_reason() {
                message.push_str(&format!(": {reason}"));
            }
        }
    }
    if let Some(details) = error.and_then(|error| error.get("details")) {
        let empty = details.is_null()
            || details.as_array().is_some_and(Vec::is_empty)
            || details.as_object().is_some_and(Map::is_empty);
        if !empty {
            let details = details.to_string();
            if details.len() <= 1000 {
                message.push_str(&format!(" details={details}"));
            }
        }
    }
    if let Some(request_id) = field("requestId") {
        message.push_str(&format!(" [requestId {request_id}]"));
    }
    message
}

pub fn negotiate_version(requested: Option<&str>) -> &'static str {
    requested
        .and_then(|version| {
            SUPPORTED_PROTOCOL_VERSIONS
                .iter()
                .find(|supported| **supported == version)
        })
        .copied()
        .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0])
}

pub fn rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_result(text: String, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

// ---------------------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// One API call a tool makes.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiRequest {
    pub method: Method,
    pub path: String,
    pub body: Option<Value>,
    pub idempotency_key: Option<String>,
}

impl ApiRequest {
    fn get(path: String) -> Self {
        Self {
            method: Method::Get,
            path,
            body: None,
            idempotency_key: None,
        }
    }

    fn post(path: String, body: Value) -> Self {
        Self {
            method: Method::Post,
            path,
            body: Some(body),
            idempotency_key: None,
        }
    }
}

pub struct ToolSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// The OpenAPI path template and method this tool calls, checked against
    /// `packages/api-client/openapi.json` in the tests.
    pub api: (Method, &'static str),
    pub write: bool,
    /// Whether repeating the call has no further effect (MCP `idempotentHint`).
    pub idempotent: bool,
    pub input_schema: fn() -> Value,
    pub build: fn(&Value) -> anyhow::Result<ApiRequest>,
}

const LIMIT_100: &str = "Page size, 1 to 100 (default 20).";

pub fn tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "agents_list",
            title: "List agents",
            description: "List agents you can see, newest first. Page with nextCursor.",
            api: (Method::Get, "/api/v1/agents"),
            write: false,
            idempotent: true,
            input_schema: || {
                object_schema(
                    json!({
                        "q": { "type": "string", "description": "Search in name and description." },
                        "status": { "type": "string", "description": "Filter by status, for example active or paused." },
                        "limit": limit_schema(100, LIMIT_100),
                        "cursor": { "type": "string", "description": "nextCursor from the previous page." }
                    }),
                    &[],
                )
            },
            build: |args| {
                Ok(ApiRequest::get(query_path(
                    "/api/v1/agents",
                    args,
                    &["q", "status", "cursor"],
                    Some(("limit", 20, 100)),
                )?))
            },
        },
        ToolSpec {
            name: "agents_get",
            title: "Get agent",
            description: "Read one agent, including its specification. Never includes credentials.",
            api: (Method::Get, "/api/v1/agents/{agent_id}"),
            write: false,
            idempotent: true,
            input_schema: || object_schema(json!({ "agentId": id_schema("Agent id.") }), &["agentId"]),
            build: |args| Ok(ApiRequest::get(id_path("/api/v1/agents", args, "agentId", "")?)),
        },
        ToolSpec {
            name: "teams_list",
            title: "List agent teams",
            description: "List agent teams you can see. Page with nextCursor.",
            api: (Method::Get, "/api/v1/agent-teams"),
            write: false,
            idempotent: true,
            input_schema: || {
                object_schema(
                    json!({
                        "limit": limit_schema(100, LIMIT_100),
                        "cursor": { "type": "string", "description": "nextCursor from the previous page." }
                    }),
                    &[],
                )
            },
            build: |args| {
                Ok(ApiRequest::get(query_path(
                    "/api/v1/agent-teams",
                    args,
                    &["cursor"],
                    Some(("limit", 20, 100)),
                )?))
            },
        },
        ToolSpec {
            name: "teams_get",
            title: "Get agent team",
            description: "Read one agent team and its steps.",
            api: (Method::Get, "/api/v1/agent-teams/{team_id}"),
            write: false,
            idempotent: true,
            input_schema: || object_schema(json!({ "teamId": id_schema("Team id.") }), &["teamId"]),
            build: |args| Ok(ApiRequest::get(id_path("/api/v1/agent-teams", args, "teamId", "")?)),
        },
        ToolSpec {
            name: "executions_list",
            title: "List executions",
            description: "List executions (agent runs) you can see, newest first. Page with nextCursor.",
            api: (Method::Get, "/api/v1/executions"),
            write: false,
            idempotent: true,
            input_schema: || {
                object_schema(
                    json!({
                        "agentId": id_schema("Only executions of this agent."),
                        "status": { "type": "string", "description": "Filter by status, for example queued, running, succeeded, failed or cancelled." },
                        "limit": limit_schema(100, LIMIT_100),
                        "cursor": { "type": "string", "description": "nextCursor from the previous page." }
                    }),
                    &[],
                )
            },
            build: |args| {
                Ok(ApiRequest::get(query_path(
                    "/api/v1/executions",
                    args,
                    &["status", "agentId", "cursor"],
                    Some(("limit", 20, 100)),
                )?))
            },
        },
        ToolSpec {
            name: "executions_get",
            title: "Get execution",
            description: "Read one execution: status, task, result and error.",
            api: (Method::Get, "/api/v1/executions/{execution_id}"),
            write: false,
            idempotent: true,
            input_schema: || {
                object_schema(json!({ "executionId": id_schema("Execution id.") }), &["executionId"])
            },
            build: |args| {
                Ok(ApiRequest::get(id_path("/api/v1/executions", args, "executionId", "")?))
            },
        },
        ToolSpec {
            name: "executions_events",
            title: "Read execution timeline",
            description: "Read an execution's timeline events in order. Continue with afterSeq set to the last seq you received.",
            api: (Method::Get, "/api/v1/executions/{execution_id}/events"),
            write: false,
            idempotent: true,
            input_schema: || {
                object_schema(
                    json!({
                        "executionId": id_schema("Execution id."),
                        "afterSeq": { "type": "integer", "minimum": 0, "description": "Only events after this sequence number." },
                        "kind": { "type": "string", "description": "Only events of this kind." },
                        "limit": limit_schema(500, "Events per call, 1 to 500 (default 100).")
                    }),
                    &["executionId"],
                )
            },
            build: |args| {
                let base = id_path("/api/v1/executions", args, "executionId", "/events")?;
                Ok(ApiRequest::get(query_path(
                    &base,
                    args,
                    &["afterSeq", "kind"],
                    Some(("limit", 100, 500)),
                )?))
            },
        },
        ToolSpec {
            name: "team_runs_list",
            title: "List team runs",
            description: "List team runs you can see, newest first. Page with nextCursor.",
            api: (Method::Get, "/api/v1/team-runs"),
            write: false,
            idempotent: true,
            input_schema: || {
                object_schema(
                    json!({
                        "teamId": id_schema("Only runs of this team."),
                        "q": { "type": "string", "description": "Search text." },
                        "limit": limit_schema(100, LIMIT_100),
                        "cursor": { "type": "string", "description": "nextCursor from the previous page." }
                    }),
                    &[],
                )
            },
            build: |args| {
                Ok(ApiRequest::get(query_path(
                    "/api/v1/team-runs",
                    args,
                    &["teamId", "q", "cursor"],
                    Some(("limit", 20, 100)),
                )?))
            },
        },
        ToolSpec {
            name: "team_runs_get",
            title: "Get team run",
            description: "Read one team run with its steps and their executions.",
            api: (Method::Get, "/api/v1/team-runs/{run_id}"),
            write: false,
            idempotent: true,
            input_schema: || object_schema(json!({ "runId": id_schema("Team run id.") }), &["runId"]),
            build: |args| Ok(ApiRequest::get(id_path("/api/v1/team-runs", args, "runId", "")?)),
        },
        // ---- operator mode -------------------------------------------------------------
        ToolSpec {
            name: "executions_start",
            title: "Start an agent run",
            description: "Queue a run of an agent with a task. Returns at once with the execution id; \
                          the run is asynchronous, so poll executions_get. The agent's autonomy level and \
                          approval rules apply: actions that need approval wait for a human in ORBIT.",
            api: (Method::Post, "/api/v1/agents/{agent_id}/executions"),
            write: true,
            idempotent: false,
            input_schema: || {
                object_schema(
                    json!({
                        "agentId": id_schema("Agent to run."),
                        "task": { "type": "string", "minLength": 1, "maxLength": 20000, "description": "The task or message for the agent." },
                        "name": { "type": "string", "maxLength": 200, "description": "Optional label for the run." },
                        "payload": { "type": "object", "description": "Optional structured input, for example a repository and branch." },
                        "idempotencyKey": idempotency_schema()
                    }),
                    &["agentId", "task"],
                )
            },
            build: |args| {
                let path = id_path("/api/v1/agents", args, "agentId", "/executions")?;
                let task = required_str(args, "task")?;
                let mut body = Map::new();
                body.insert("task".into(), json!(task));
                if let Some(name) = optional_str(args, "name")? {
                    body.insert("name".into(), json!(name));
                }
                if let Some(payload) = optional_object(args, "payload")? {
                    body.insert("payload".into(), payload);
                }
                let mut request = ApiRequest::post(path, Value::Object(body));
                request.idempotency_key = Some(idempotency_key(args)?);
                Ok(request)
            },
        },
        ToolSpec {
            name: "executions_cancel",
            title: "Cancel an agent run",
            description: "Request cancellation of a queued or running execution. The worker stops it shortly after.",
            api: (Method::Post, "/api/v1/executions/{execution_id}/cancel"),
            write: true,
            idempotent: true,
            input_schema: || {
                object_schema(json!({ "executionId": id_schema("Execution to cancel.") }), &["executionId"])
            },
            build: |args| {
                Ok(ApiRequest::post(
                    id_path("/api/v1/executions", args, "executionId", "/cancel")?,
                    json!({}),
                ))
            },
        },
        ToolSpec {
            name: "team_runs_start",
            title: "Start a team run",
            description: "Start a run of an agent team. Without a task the team's own instructions are used. \
                          Returns the run and its first steps; poll team_runs_get. Autonomy and approval rules apply.",
            api: (Method::Post, "/api/v1/agent-teams/{team_id}/runs"),
            write: true,
            idempotent: false,
            input_schema: || {
                object_schema(
                    json!({
                        "teamId": id_schema("Team to run."),
                        "task": { "type": "string", "maxLength": 20000, "description": "Optional task; defaults to the team's instructions." },
                        "payload": { "type": "object", "description": "Optional structured input, for example a repository and branch." },
                        "idempotencyKey": idempotency_schema()
                    }),
                    &["teamId"],
                )
            },
            build: |args| {
                let path = id_path("/api/v1/agent-teams", args, "teamId", "/runs")?;
                let mut body = Map::new();
                if let Some(task) = optional_str(args, "task")? {
                    body.insert("task".into(), json!(task));
                }
                if let Some(payload) = optional_object(args, "payload")? {
                    body.insert("payload".into(), payload);
                }
                let mut request = ApiRequest::post(path, Value::Object(body));
                request.idempotency_key = Some(idempotency_key(args)?);
                Ok(request)
            },
        },
        ToolSpec {
            name: "team_runs_cancel",
            title: "Cancel a team run",
            description: "Stop a team run: cancel its live executions and mark the run cancelled.",
            api: (Method::Post, "/api/v1/team-runs/{run_id}/cancel"),
            write: true,
            idempotent: true,
            input_schema: || object_schema(json!({ "runId": id_schema("Team run to cancel.") }), &["runId"]),
            build: |args| {
                Ok(ApiRequest::post(
                    id_path("/api/v1/team-runs", args, "runId", "/cancel")?,
                    json!({}),
                ))
            },
        },
    ]
}

fn find_tool(name: &str) -> Option<ToolSpec> {
    tool_specs().into_iter().find(|spec| spec.name == name)
}

/// The `tools/list` entries for a mode, in a fixed order.
pub fn tools(mode: Mode) -> Vec<Value> {
    tool_specs()
        .into_iter()
        .filter(|spec| !spec.write || mode == Mode::Operator)
        .map(|spec| {
            json!({
                "name": spec.name,
                "title": spec.title,
                "description": spec.description,
                "inputSchema": (spec.input_schema)(),
                "annotations": {
                    "title": spec.title,
                    "readOnlyHint": !spec.write,
                    "destructiveHint": spec.write && spec.name.ends_with("_cancel"),
                    "idempotentHint": spec.idempotent,
                    "openWorldHint": spec.write,
                },
            })
        })
        .collect()
}

fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn id_schema(description: &str) -> Value {
    json!({ "type": "string", "format": "uuid", "description": description })
}

fn limit_schema(maximum: u32, description: &str) -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": maximum, "description": description })
}

fn idempotency_schema() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": 200,
        "description": "Key that makes a retry return the first run instead of starting another. \
                        Generated when left out; the result returns it, and so does an error after which \
                        the run may have started."
    })
}

// ---- argument helpers ---------------------------------------------------------------

fn required_str<'a>(args: &'a Value, key: &str) -> anyhow::Result<&'a str> {
    optional_str(args, key)?.ok_or_else(|| anyhow!("{key} is required"))
}

fn optional_str<'a>(args: &'a Value, key: &str) -> anyhow::Result<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str())),
        Some(_) => bail!("{key} must be a string"),
    }
}

fn optional_object(args: &Value, key: &str) -> anyhow::Result<Option<Value>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value @ Value::Object(_)) => Ok(Some(value.clone())),
        Some(_) => bail!("{key} must be an object"),
    }
}

/// An id argument as a path segment. Ids are UUIDs, so anything else is refused before
/// it reaches the URL.
fn id_path(base: &str, args: &Value, key: &str, suffix: &str) -> anyhow::Result<String> {
    let id = required_str(args, key)?.trim();
    let id = uuid::Uuid::parse_str(id).map_err(|_| anyhow!("{key} must be a UUID"))?;
    Ok(format!("{base}/{id}{suffix}"))
}

fn idempotency_key(args: &Value) -> anyhow::Result<String> {
    match optional_str(args, "idempotencyKey")? {
        Some(key) if key.len() > 200 => bail!("idempotencyKey must be at most 200 characters"),
        Some(key) => Ok(key.to_string()),
        None => Ok(format!("mcp-{}", uuid::Uuid::now_v7())),
    }
}

/// Builds `base?key=value&...` from string or number arguments, with a bounded default
/// `limit` so a list never returns more than the client asked for.
fn query_path(
    base: &str,
    args: &Value,
    keys: &[&str],
    limit: Option<(&str, u64, u64)>,
) -> anyhow::Result<String> {
    let mut params = Vec::new();
    if let Some((key, default, max)) = limit {
        let value = match args.get(key) {
            None | Some(Value::Null) => default,
            Some(value) => value
                .as_u64()
                .filter(|value| (1..=max).contains(value))
                .ok_or_else(|| anyhow!("{key} must be an integer from 1 to {max}"))?,
        };
        params.push(format!("{key}={value}"));
    }
    for key in keys {
        let text = match args.get(*key) {
            None | Some(Value::Null) => continue,
            Some(Value::String(text)) => text.trim().to_string(),
            Some(Value::Number(number)) => number.to_string(),
            Some(_) => bail!("{key} must be a string or a number"),
        };
        if !text.is_empty() {
            params.push(format!("{}={}", encode(key), encode(&text)));
        }
    }
    Ok(if params.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", params.join("&"))
    })
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0199a1b2-0000-7000-8000-000000000001";

    fn build(name: &str, args: Value) -> anyhow::Result<ApiRequest> {
        (find_tool(name).expect("tool").build)(&args)
    }

    #[test]
    fn tool_names_are_portable() {
        // Letters, digits, `_` and `-` only: some clients and model APIs reject dots.
        for spec in tool_specs() {
            assert!(
                spec.name.len() <= 64
                    && spec
                        .name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
                "{}",
                spec.name
            );
        }
    }

    #[test]
    fn read_only_mode_lists_no_write_tools() {
        let names: Vec<String> = tools(Mode::ReadOnly)
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names.len(), 9);
        assert!(names
            .iter()
            .all(|name| !name.ends_with("_start") && !name.ends_with("_cancel")));
        assert!(tools(Mode::ReadOnly)
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true));
        let operator = tools(Mode::Operator);
        assert_eq!(operator.len(), 13);
        let start = operator
            .iter()
            .find(|tool| tool["name"] == "executions_start")
            .unwrap();
        assert_eq!(start["annotations"]["readOnlyHint"], false);
        // Without a key each start is a new run, so a repeat is not free.
        for tool in &operator {
            let name = tool["name"].as_str().unwrap();
            assert_eq!(
                tool["annotations"]["idempotentHint"],
                !name.ends_with("_start"),
                "{name}"
            );
        }
    }

    #[test]
    fn operator_inputs_expose_no_override_fields() {
        for tool in tools(Mode::Operator) {
            let properties = tool["inputSchema"]["properties"].as_object().unwrap();
            for forbidden in [
                "autoApprove",
                "harness",
                "harnessOverride",
                "placement",
                "skills",
            ] {
                assert!(
                    !properties.contains_key(forbidden),
                    "{} {forbidden}",
                    tool["name"]
                );
            }
        }
    }

    #[test]
    fn query_builder_encodes_bounds_and_defaults() {
        let request = build(
            "agents_list",
            json!({ "q": "a b", "status": "", "limit": 2 }),
        )
        .unwrap();
        assert_eq!(request.path, "/api/v1/agents?limit=2&q=a%20b");
        let request = build("agents_list", json!({})).unwrap();
        assert_eq!(request.path, "/api/v1/agents?limit=20");
        assert!(build("agents_list", json!({ "limit": 0 })).is_err());
        assert!(build("agents_list", json!({ "limit": 101 })).is_err());
        assert!(build("agents_list", json!({ "limit": "5&x=1" })).is_err());
        let events = build(
            "executions_events",
            json!({ "executionId": ID, "afterSeq": 7, "limit": 500 }),
        )
        .unwrap();
        assert_eq!(
            events.path,
            format!("/api/v1/executions/{ID}/events?limit=500&afterSeq=7")
        );
    }

    #[test]
    fn ids_must_be_uuids() {
        assert!(build("agents_get", json!({})).is_err());
        assert!(build("agents_get", json!({ "agentId": "../settings" })).is_err());
        assert_eq!(
            build("agents_get", json!({ "agentId": ID })).unwrap().path,
            format!("/api/v1/agents/{ID}")
        );
    }

    #[test]
    fn starts_carry_an_idempotency_key() {
        let request = build("executions_start", json!({ "agentId": ID, "task": "hi" })).unwrap();
        assert_eq!(request.method, Method::Post);
        assert!(request
            .idempotency_key
            .as_deref()
            .unwrap()
            .starts_with("mcp-"));
        assert_eq!(request.body, Some(json!({ "task": "hi" })));
        let request = build(
            "team_runs_start",
            json!({ "teamId": ID, "idempotencyKey": "k-1", "payload": { "branch": "main" } }),
        )
        .unwrap();
        assert_eq!(request.idempotency_key.as_deref(), Some("k-1"));
        assert_eq!(
            request.body,
            Some(json!({ "payload": { "branch": "main" } }))
        );
        assert!(build("executions_start", json!({ "agentId": ID })).is_err());
        assert!(build(
            "executions_start",
            json!({ "agentId": ID, "task": "x", "payload": "s" })
        )
        .is_err());
    }

    #[test]
    fn version_negotiation_echoes_supported_and_falls_back_to_latest() {
        assert_eq!(negotiate_version(Some("2024-11-05")), "2024-11-05");
        assert_eq!(negotiate_version(Some("2025-06-18")), "2025-06-18");
        assert_eq!(negotiate_version(Some("1999-01-01")), "2025-11-25");
        assert_eq!(negotiate_version(None), "2025-11-25");
    }

    #[test]
    fn api_errors_are_reduced_to_the_envelope() {
        let body = r#"{"error":{"code":"forbidden","message":"missing executions:create","details":null,"requestId":"r-1"},"secret":"x"}"#;
        let message = api_error_message(reqwest::StatusCode::FORBIDDEN, body);
        assert_eq!(
            message,
            "ORBIT API returned HTTP 403 (forbidden): missing executions:create [requestId r-1]"
        );
        let message = api_error_message(reqwest::StatusCode::BAD_GATEWAY, "<html>proxy</html>");
        assert_eq!(message, "ORBIT API returned HTTP 502: Bad Gateway");
    }

    #[test]
    fn oversized_pages_are_cut_without_a_cursor() {
        let server = Server::new(Config {
            api_url: "http://x".into(),
            mode: Mode::ReadOnly,
            max_output_bytes: 4096,
        });
        let items: Vec<Value> = (0..100)
            .map(|i| json!({ "id": i, "text": "x".repeat(100) }))
            .collect();
        let text = server.bounded(json!({ "items": items, "nextCursor": "c" }));
        assert!(text.len() <= 4096);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert!(value.get("nextCursor").is_none());
        let returned = value["truncated"]["returnedItems"].as_u64().unwrap();
        assert!(returned > 0 && returned < 100);
        assert_eq!(value["items"].as_array().unwrap().len() as u64, returned);

        // One large record keeps its shape; long strings are shortened.
        let text = server.bounded(json!({ "id": "e1", "result": "x".repeat(10_000) }));
        assert!(text.len() <= 4096);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["id"], "e1");
        assert!(value["result"]
            .as_str()
            .unwrap()
            .contains("more characters"));
        assert_eq!(value["truncated"]["stringsShortened"], 1);

        // A page whose first item alone is too large still returns that item, shortened.
        let text = server.bounded(
            json!({ "items": [{ "id": 1, "log": "y".repeat(20_000) }], "nextCursor": "c" }),
        );
        assert!(text.len() <= 4096);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["items"][0]["id"], 1);

        // Something that cannot be shortened (many small values) gets a notice.
        let many: Vec<u32> = (0..5_000).collect();
        let text = server.bounded(json!({ "values": many }));
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["truncated"], true);
    }

    #[test]
    fn modes_parse() {
        assert_eq!(Mode::parse("").unwrap(), Mode::ReadOnly);
        assert_eq!(Mode::parse("Operator").unwrap(), Mode::Operator);
        assert!(Mode::parse("admin").is_err());
    }
}
