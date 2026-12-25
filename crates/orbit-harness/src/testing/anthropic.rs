//! Stand-ins for testing the Claude Code adapter against the real CLI without a model
//! account: a scripted Anthropic Messages endpoint and the small HTTP server under it.
//!
//! The model is the one part of a Claude Code run that the policy tests do not need to
//! be real. It plays a fixed list of tool calls, so a test decides exactly which tool the
//! CLI is asked to run and can then check what the CLI, the policy hook and the broker
//! did with it. No credentials are used and nothing is spent.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

/// An HTTP answer of [`serve`].
pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

impl Reply {
    pub fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.to_string(),
        }
    }
}

/// Serves every connection on its own thread, so a held `/policy` answer does not block
/// the others. Returns the base URL.
pub fn serve<F>(handler: F) -> String
where
    F: Fn(&str, &str, &Value) -> Reply + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handler = Arc::new(handler);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let handler = handler.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                let mut length = 0usize;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let header = line.trim_end();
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
                    return;
                }
                let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
                let reply = handler(&method, &path, &body);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {} X\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    reply.status,
                    reply.content_type,
                    reply.body.len(),
                    reply.body
                );
            });
        }
    });
    url
}

/// One tool call the model makes.
#[derive(Clone)]
pub struct Step {
    tool: String,
    input: Value,
    /// The conversation that makes this call: `None` is the run itself, `Some(marker)` a
    /// subagent whose task contains the marker.
    conversation: Option<String>,
}

impl Step {
    pub fn new(tool: &str, input: Value) -> Self {
        Self {
            tool: tool.to_string(),
            input,
            conversation: None,
        }
    }

    /// Makes this a call of the subagent whose task contains `marker`.
    pub fn in_subagent(mut self, marker: &str) -> Self {
        self.conversation = Some(marker.to_string());
        self
    }
}

/// The text ORBIT's run prompt starts with; it marks the run's own conversation.
const RUN_PROMPT_MARKER: &str = "# Run instruction";

/// A stand-in for the Anthropic Messages API. Each conversation makes its steps in
/// order, one per turn, and then answers `DONE`. Every turn reports 11 input and 7
/// output tokens.
pub struct ScriptedModel {
    pub url: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl ScriptedModel {
    /// Every `/v1/messages` request body, in order.
    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    /// Requests of the run's own conversation (not a subagent's, not a side request).
    pub fn main_requests(&self) -> Vec<Value> {
        self.requests()
            .into_iter()
            .filter(|body| body["messages"].to_string().contains(RUN_PROMPT_MARKER))
            .collect()
    }

    /// The environment that points the CLI at this model, with a home of its own, so
    /// nothing of the developer's Claude Code setup or login is used.
    pub fn env(&self, home: &Path) -> Vec<(String, String)> {
        vec![
            ("HOME".into(), home.to_string_lossy().into_owned()),
            ("ANTHROPIC_API_KEY".into(), "sk-ant-orbit-standin".into()),
            ("ANTHROPIC_BASE_URL".into(), self.url.clone()),
            (
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
                "1".into(),
            ),
            ("DISABLE_TELEMETRY".into(), "1".into()),
        ]
    }

    pub fn start(steps: Vec<Step>) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let markers: Vec<String> = steps
            .iter()
            .filter_map(|step| step.conversation.clone())
            .collect();
        let url = serve(move |method, path, body| {
            if method != "POST" || !path.starts_with("/v1/messages") {
                return Reply::json(
                    404,
                    json!({ "type": "error", "error": { "type": "not_found_error", "message": "not served" } }),
                );
            }
            if path.contains("count_tokens") {
                return Reply::json(200, json!({ "input_tokens": 10 }));
            }
            recorded.lock().unwrap().push(body.clone());

            let empty = Vec::new();
            let messages = body["messages"].as_array().unwrap_or(&empty);
            let first = messages.first().map(Value::to_string).unwrap_or_default();
            let conversation = markers
                .iter()
                .find(|marker| first.contains(marker.as_str()));
            let done = messages
                .iter()
                .filter(|message| message["role"] == "user")
                .flat_map(|message| message["content"].as_array().cloned().unwrap_or_default())
                .filter(|block| block["type"] == "tool_result")
                .count();
            let has_tools = body["tools"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty());
            let next = steps
                .iter()
                .filter(|step| step.conversation.as_ref() == conversation)
                .nth(done)
                .filter(|_| has_tools);
            let (content, stop) = match next {
                Some(step) => (
                    json!({ "type": "tool_use", "id": format!("toolu_{done:04}"), "name": step.tool, "input": step.input }),
                    "tool_use",
                ),
                None => (json!({ "type": "text", "text": "DONE" }), "end_turn"),
            };
            message_reply(body, content, stop, (0, 0))
        });
        Self { url, requests }
    }
}

/// The Messages API answer with one content block, streamed when the request asks for a
/// stream. Reports 11 input and 7 output tokens, and `cached` as read from and written to
/// the prompt cache.
fn message_reply(body: &Value, content: Value, stop: &str, cached: (i64, i64)) -> Reply {
    let usage = json!({ "input_tokens": 11, "output_tokens": 7, "cache_creation_input_tokens": cached.1, "cache_read_input_tokens": cached.0 });
    let message = json!({
        "id": "msg_standin", "type": "message", "role": "assistant",
        "model": body["model"], "content": [content.clone()],
        "stop_reason": stop, "stop_sequence": null, "usage": usage,
    });
    if body["stream"] != true {
        return Reply::json(200, message);
    }
    let mut start = message.clone();
    start["content"] = json!([]);
    start["stop_reason"] = Value::Null;
    let (block_start, delta) = if stop == "tool_use" {
        let mut block = content.clone();
        block["input"] = json!({});
        (
            block,
            json!({ "type": "input_json_delta", "partial_json": content["input"].to_string() }),
        )
    } else {
        (
            json!({ "type": "text", "text": "" }),
            json!({ "type": "text_delta", "text": content["text"] }),
        )
    };
    let events = [
        json!({ "type": "message_start", "message": start }),
        json!({ "type": "content_block_start", "index": 0, "content_block": block_start }),
        json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": stop, "stop_sequence": null }, "usage": { "output_tokens": 7 } }),
        json!({ "type": "message_stop" }),
    ];
    let body = events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect::<String>();
    Reply {
        status: 200,
        content_type: "text/event-stream",
        body,
    }
}

/// How [`ScriptedModel::answering`] answers a user message that contains `when`.
#[derive(Clone)]
pub struct Rule {
    when: String,
    delay: std::time::Duration,
    calls: Vec<(String, Value)>,
    answer: String,
    cached: (i64, i64),
}

impl Rule {
    /// Applies to a user message that contains `text`. Answers `DONE` at once.
    pub fn when(text: &str) -> Self {
        Self {
            when: text.to_string(),
            delay: std::time::Duration::ZERO,
            calls: Vec::new(),
            answer: "DONE".to_string(),
            cached: (0, 0),
        }
    }

    /// Wait this long before every answer to the message, like a model that is thinking.
    pub fn after(mut self, delay: std::time::Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Make this tool call first; several calls are made one after the other.
    pub fn call(mut self, tool: &str, input: Value) -> Self {
        self.calls.push((tool.to_string(), input));
        self
    }

    /// The final answer to the message.
    pub fn answer(mut self, text: &str) -> Self {
        self.answer = text.to_string();
        self
    }

    /// Report this many tokens read from and written to the prompt cache with every answer.
    pub fn cached(mut self, read: i64, write: i64) -> Self {
        self.cached = (read, write);
        self
    }
}

/// The text of a user message that a person (or ORBIT) wrote, as opposed to one that
/// only carries tool results.
fn user_text(message: &Value) -> Option<String> {
    if message["role"] != "user" {
        return None;
    }
    let text = match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    (!text.trim().is_empty()).then_some(text)
}

impl ScriptedModel {
    /// A model for a conversation with many turns, as a long-running harness instance
    /// has: the answer follows the latest user message. The first rule whose text the
    /// message contains decides; without one the answer is `DONE`.
    pub fn answering(rules: Vec<Rule>) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let url = serve(move |method, path, body| {
            if method != "POST" || !path.starts_with("/v1/messages") {
                return Reply::json(
                    404,
                    json!({ "type": "error", "error": { "type": "not_found_error", "message": "not served" } }),
                );
            }
            if path.contains("count_tokens") {
                return Reply::json(200, json!({ "input_tokens": 10 }));
            }
            recorded.lock().unwrap().push(body.clone());

            let empty = Vec::new();
            let messages = body["messages"].as_array().unwrap_or(&empty);
            let latest = messages
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, message)| user_text(message).map(|text| (index, text)));
            let Some((index, text)) = latest else {
                return message_reply(
                    body,
                    json!({ "type": "text", "text": "DONE" }),
                    "end_turn",
                    (0, 0),
                );
            };
            let Some(rule) = rules.iter().find(|rule| text.contains(&rule.when)) else {
                return message_reply(
                    body,
                    json!({ "type": "text", "text": "DONE" }),
                    "end_turn",
                    (0, 0),
                );
            };
            let results = messages[index..]
                .iter()
                .filter(|message| message["role"] == "user")
                .flat_map(|message| message["content"].as_array().cloned().unwrap_or_default())
                .filter(|block| block["type"] == "tool_result")
                .count();
            let has_tools = body["tools"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty());
            std::thread::sleep(rule.delay);
            match rule.calls.get(results).filter(|_| has_tools) {
                Some((tool, input)) => message_reply(
                    body,
                    json!({ "type": "tool_use", "id": format!("toolu_{:04}", messages.len()), "name": tool, "input": input }),
                    "tool_use",
                    rule.cached,
                ),
                None => message_reply(
                    body,
                    json!({ "type": "text", "text": rule.answer }),
                    "end_turn",
                    rule.cached,
                ),
            }
        });
        Self { url, requests }
    }
}
