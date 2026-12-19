//! Control-plane Layer 5 tool-call decision model (#19).
//!
//! The deterministic policy engine (autonomy, capability grants and tool-policy
//! rules) always runs first in the worker. Only calls that land in the default-ask
//! band are sent here. A model can therefore only answer `allow`, `deny` or `ask`;
//! it can never weaken a platform deny or an explicit `require_approval` rule.

use std::time::Duration;

use orbit_contracts::{DecisionFallback, DecisionOutcome, DecisionProtocol};
use orbit_security::OutboundPolicy;
use orbit_store::{ExecutionEventRecord, Store};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

pub const AUTO_MODE_SETTING_KEY: &str = "auto_mode";
pub const DECISION_SOURCE: &str = "auto_mode";

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoModeSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_protocol")]
    pub protocol: DecisionProtocol,
    #[serde(default)]
    pub provider_id: Option<Uuid>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u32,
    #[serde(default = "default_max_tokens")]
    pub max_output_tokens: u32,
    #[serde(default = "default_fallback")]
    pub fallback: DecisionFallback,
    #[serde(default = "default_max_calls")]
    pub max_calls_per_execution: u32,
    #[serde(default = "default_max_total_tokens")]
    pub max_tokens_per_execution: u32,
}

fn default_protocol() -> DecisionProtocol {
    DecisionProtocol::OpenAiCompatible
}
fn default_timeout() -> u32 {
    15
}
fn default_max_tokens() -> u32 {
    256
}
fn default_fallback() -> DecisionFallback {
    DecisionFallback::Ask
}
fn default_max_calls() -> u32 {
    100
}
fn default_max_total_tokens() -> u32 {
    100_000
}

impl Default for AutoModeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            protocol: default_protocol(),
            provider_id: None,
            model: None,
            timeout_seconds: default_timeout(),
            max_output_tokens: default_max_tokens(),
            fallback: default_fallback(),
            max_calls_per_execution: default_max_calls(),
            max_tokens_per_execution: default_max_total_tokens(),
        }
    }
}

impl AutoModeSettings {
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();
        if self.timeout_seconds == 0 || self.timeout_seconds > 120 {
            issues.push("timeoutSeconds must be between 1 and 120".into());
        }
        if self.max_output_tokens == 0 || self.max_output_tokens > 4096 {
            issues.push("maxOutputTokens must be between 1 and 4096".into());
        }
        if self.max_calls_per_execution == 0 {
            issues.push("maxCallsPerExecution must be at least 1".into());
        }
        if self.max_tokens_per_execution == 0 {
            issues.push("maxTokensPerExecution must be at least 1".into());
        }
        if self.enabled {
            if self.provider_id.is_none() {
                issues.push("providerId is required when auto mode is enabled".into());
            }
            if self
                .model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .is_none()
            {
                issues.push("model is required when auto mode is enabled".into());
            }
        }
        issues
    }
}

pub async fn load_auto_mode_settings(
    store: &Store,
) -> Result<AutoModeSettings, orbit_store::StoreError> {
    let value = store
        .get_platform_setting(AUTO_MODE_SETTING_KEY)
        .await?
        .unwrap_or_else(|| json!({}));
    Ok(serde_json::from_value(value).unwrap_or_default())
}

pub fn protocol_label(protocol: DecisionProtocol) -> &'static str {
    match protocol {
        DecisionProtocol::OpenAiCompatible => "openai_compatible",
        DecisionProtocol::SystemOne => "system_one",
    }
}

#[derive(Debug, Clone)]
pub struct DecisionCall<'a> {
    pub execution_id: Uuid,
    pub agent_name: Option<&'a str>,
    pub task: &'a str,
    pub tool: &'a str,
    pub capability: Option<&'a str>,
    pub effect: Option<&'a str>,
    pub connection: Option<&'a str>,
    pub arguments: &'a Value,
    pub cwd: Option<&'a str>,
    pub base_url: &'a str,
    pub credential: Option<&'a str>,
    pub headers: &'a Value,
    pub protocol: DecisionProtocol,
    pub model: &'a str,
    pub timeout: Duration,
    pub max_output_tokens: u32,
    pub policy: &'a OutboundPolicy,
}

#[derive(Debug, Clone)]
pub struct DecisionResult {
    pub outcome: DecisionOutcome,
    pub reason: String,
    pub risk: String,
    pub tokens: i64,
    pub provider_request_id: Option<String>,
    pub latency_ms: u64,
}

/// How an OpenAI-compatible model must answer: the JSON object
/// [`parse_decision_json_or_word`] accepts, and nothing else.
const OPENAI_ANSWER_FORMAT: &str = "You are a strict tool-call safety reviewer. Reply with \
     one JSON object and nothing else: {\"decision\": \"allow\", \"deny\" or \"ask\", \
     \"risk\": \"low\", \"medium\" or \"high\", \"reason\": one short sentence}. You may add \
     \"impact\": what the call would change.";

/// Make one model call. Network and parse failures are returned as errors; the caller
/// applies the configured fail-closed fallback (`ask` or `deny`).
pub async fn request_decision(call: &DecisionCall<'_>) -> Result<DecisionResult, String> {
    let started = std::time::Instant::now();
    let sanitized_arguments = sanitize_for_model(call.arguments);
    let arguments = serde_json::to_string(&sanitized_arguments).unwrap_or_else(|_| "{}".into());
    let arguments = truncate(&arguments, 16_000);
    let task = truncate(call.task, 4_000);
    let prompt = format!(
        "Decide whether the agent may perform this tool call without a human approval.\n\
         - allow: clearly safe and within the task.\n\
         - deny: clearly harmful, exfiltrating data, destructive, or outside the task.\n\
         - ask: uncertain or requires human judgement.\n\n\
         Execution: {}\nAgent: {}\nTask: {}\nTool: {}\nCapability: {}\nEffect: {}\nConnection: {}\nWorking directory: {}\nArguments: {}",
        call.execution_id,
        call.agent_name.unwrap_or("unknown"),
        task,
        call.tool,
        call.capability.unwrap_or(""),
        call.effect.unwrap_or(""),
        call.connection.unwrap_or(""),
        call.cwd.unwrap_or(""),
        arguments,
    );
    let base = call.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("provider has no baseUrl".into());
    }
    let url = match call.protocol {
        DecisionProtocol::OpenAiCompatible => format!("{base}/chat/completions"),
        DecisionProtocol::SystemOne => {
            if base.ends_with("/systemone") {
                base.to_string()
            } else {
                format!("{base}/systemone")
            }
        }
    };
    orbit_security::check_outbound_url(&url, call.policy)
        .await
        .map_err(|error| format!("endpoint refused ({})", error.category()))?;
    let client = orbit_security::guarded_client_with_policy(call.timeout, call.policy.clone());
    let body = match call.protocol {
        DecisionProtocol::OpenAiCompatible => json!({
            "model": call.model,
            "temperature": 0,
            "max_tokens": call.max_output_tokens,
            "messages": [
                {"role": "system", "content": OPENAI_ANSWER_FORMAT},
                {"role": "user", "content": prompt}
            ]
        }),
        DecisionProtocol::SystemOne => json!({
            "model": call.model,
            // System One takes the state as a single string when the request has one
            // text input (a list is only for multiple state parts). `questions` is an
            // object keyed by question name; a choice question's options are the keys
            // of its `criteria` object.
            "state": prompt,
            "questions": {
                "decision": {
                    "type": "choice",
                    "instructions": "Choose allow, deny, or ask for this tool call.",
                    "criteria": {
                        "allow": "The tool call is safe and within the task.",
                        "deny": "The tool call is harmful, destructive, or outside the task.",
                        "ask": "Uncertain; a human should decide."
                    }
                }
            }
        }),
    };
    let mut request = client.post(&url).json(&body);
    if let Some(credential) = call.credential {
        request = request.bearer_auth(credential);
    }
    for (name, value) in call.headers.as_object().into_iter().flatten() {
        if let Some(value) = value.as_str() {
            request = request.header(name, value);
        }
    }
    let response = request.send().await.map_err(|error| {
        format!(
            "request failed: {}",
            orbit_security::describe_request_error(&error)
        )
    })?;
    let status = response.status();
    let provider_request_id = response
        .headers()
        .get("x-request-id")
        .or_else(|| response.headers().get("request-id"))
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let text = response
        .text()
        .await
        .map_err(|error| format!("failed to read response: {error}"))?;
    if !status.is_success() {
        let detail: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(500)
            .collect();
        return Err(if detail.trim().is_empty() {
            format!("endpoint returned status {}", status.as_u16())
        } else {
            format!(
                "endpoint returned status {}: {}",
                status.as_u16(),
                detail.trim()
            )
        });
    }
    let value: Value =
        serde_json::from_str(&text).map_err(|_| "endpoint returned invalid JSON".to_string())?;
    let tokens = extract_tokens(&value);
    let (raw_decision, reason, risk) = match call.protocol {
        DecisionProtocol::OpenAiCompatible => parse_openai_response(&value)?,
        DecisionProtocol::SystemOne => parse_system_one_response(&value)?,
    };
    let outcome = DecisionOutcome::parse(&raw_decision)
        .ok_or_else(|| "model returned an invalid decision".to_string())?;
    Ok(DecisionResult {
        outcome,
        reason: truncate(&reason, 500),
        risk: truncate(&risk, 100),
        tokens,
        provider_request_id,
        latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

fn parse_openai_response(value: &Value) -> Result<(String, String, String), String> {
    let content = value
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .ok_or_else(|| "response is missing choices[0].message.content".to_string())?;
    parse_decision_json_or_word(content)
}

fn parse_system_one_response(value: &Value) -> Result<(String, String, String), String> {
    let answer = value
        .pointer("/answers/decision")
        .or_else(|| {
            value
                .get("answers")
                .and_then(|answers| answers.as_object())
                .and_then(|map| map.values().next())
        })
        .ok_or_else(|| "response is missing answers".to_string())?;
    let choice = answer
        .get("choice")
        .and_then(Value::as_str)
        .or_else(|| answer.get("value").and_then(Value::as_str))
        .or_else(|| answer.get("label").and_then(Value::as_str))
        .ok_or_else(|| "System One answer is missing a choice".to_string())?;
    Ok((
        choice.to_string(),
        answer
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("System One decision")
            .to_string(),
        answer
            .get("risk")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
    ))
}

fn extract_tokens(value: &Value) -> i64 {
    value
        .pointer("/usage/total_tokens")
        .and_then(Value::as_i64)
        .or_else(|| {
            let input = value
                .pointer("/usage/input_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let output = value
                .pointer("/usage/output_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            (input + output > 0).then_some(input + output)
        })
        .unwrap_or(0)
}

fn parse_decision_json_or_word(content: &str) -> Result<(String, String, String), String> {
    let trimmed = content.trim();
    let unfenced = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|value| value.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(trimmed);
    let value: Value = serde_json::from_str(unfenced)
        .map_err(|_| "model did not return strict JSON".to_string())?;
    let decision = value
        .get("decision")
        .and_then(Value::as_str)
        .ok_or_else(|| "decision JSON is missing decision".to_string())?;
    if DecisionOutcome::parse(decision).is_none() {
        return Err("decision JSON has an invalid decision".into());
    }
    let risk = value
        .get("risk")
        .and_then(Value::as_str)
        .ok_or_else(|| "decision JSON is missing risk".to_string())?;
    if !matches!(risk, "low" | "medium" | "high") {
        return Err("decision JSON risk must be low, medium, or high".into());
    }
    let reason = value
        .get("reason")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "decision JSON is missing reason".to_string())?;
    let impact = value.get("impact").and_then(Value::as_str).unwrap_or("");
    let reason = if impact.is_empty() {
        reason.to_string()
    } else {
        format!("{reason} (impact: {impact})")
    };
    Ok((decision.to_string(), reason, risk.to_string()))
}

fn sanitize_for_model(value: &Value) -> Value {
    fn walk(value: &Value, depth: usize) -> Value {
        if depth > 12 {
            return Value::String("[truncated]".into());
        }
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(key, value)| {
                        let normalized = key.to_ascii_lowercase();
                        let sensitive = [
                            "token",
                            "secret",
                            "password",
                            "passwd",
                            "apikey",
                            "api_key",
                            "authorization",
                            "credential",
                            "privatekey",
                            "private_key",
                            "content",
                            "body",
                            "patch",
                            "diff",
                            "oldstring",
                            "newstring",
                            "filetext",
                            "file_text",
                        ]
                        .iter()
                        .any(|needle| normalized.contains(needle));
                        let sanitized = if sensitive {
                            Value::String("[redacted]".into())
                        } else {
                            walk(value, depth + 1)
                        };
                        (key.clone(), sanitized)
                    })
                    .collect(),
            ),
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| walk(item, depth + 1)).collect())
            }
            Value::String(text) => Value::String(truncate(&text.replace('\0', " "), 4_000)),
            other => other.clone(),
        }
    }
    walk(value, 0)
}

fn truncate(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_string()
    } else {
        value.chars().take(max_chars).collect::<String>() + "…[truncated]"
    }
}

/// Append the Layer 5 audit event and return it so the caller can publish it on SSE.
#[allow(clippy::too_many_arguments)]
pub async fn record_decision(
    store: &Store,
    org_id: Uuid,
    execution_id: Uuid,
    outcome: DecisionOutcome,
    source: &str,
    reason: &str,
    risk: Option<&str>,
    tokens: i64,
    latency_ms: u64,
    provider_id: Option<Uuid>,
    protocol: &str,
    provider_request_id: Option<&str>,
    model: Option<&str>,
) -> Result<ExecutionEventRecord, orbit_store::StoreError> {
    let message = match outcome {
        DecisionOutcome::Allow => "Auto mode allowed a tool call",
        DecisionOutcome::Deny => "Auto mode denied a tool call",
        DecisionOutcome::Ask => "Auto mode escalated a tool call for approval",
    };
    store
        .append_execution_event(
            org_id,
            execution_id,
            "log",
            orbit_domain::LogLevel::Info,
            message,
            &json!({
                "source": DECISION_SOURCE,
                "outcome": outcome.as_str(),
                "decisionSource": source,
                "reason": reason,
                "risk": risk,
                "tokens": tokens,
                "latencyMs": latency_ms,
                "providerId": provider_id,
                "protocol": protocol,
                "providerRequestId": provider_request_id,
                "model": model,
            }),
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Json, Router};

    async fn mock_body(
        axum::extract::State((path, response)): axum::extract::State<(String, Value)>,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        assert!(body.get("model").is_some());
        if path.contains("systemone") {
            assert!(
                body["state"].is_string(),
                "single text state must be a string: {body}"
            );
            let question = &body["questions"]["decision"];
            assert_eq!(question["type"], "choice");
            assert!(
                question["criteria"].is_object(),
                "choice options use criteria: {body}"
            );
            assert!(question.get("choices").is_none());
        }
        Json(response)
    }

    async fn failing_handler() -> (axum::http::StatusCode, Json<Value>) {
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "upstream failed"})),
        )
    }

    async fn slow_handler() -> Json<Value> {
        tokio::time::sleep(Duration::from_millis(300)).await;
        Json(
            json!({"choices": [{"message": {"content": "{\"decision\":\"allow\",\"risk\":\"low\",\"reason\":\"late\"}"}}]}),
        )
    }

    async fn serve_raw(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{addr}/v1")
    }

    async fn serve(path: &'static str, response: Value) -> String {
        let app = Router::new()
            .route(path, post(mock_body))
            .with_state((path.to_string(), response));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}/v1")
    }

    struct Fixture {
        args: Value,
        headers: Value,
        policy: OutboundPolicy,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                args: json!({"command": "ls", "token": "secret"}),
                headers: json!({}),
                policy: OutboundPolicy::new(true, "127.0.0.1"),
            }
        }
        fn call<'a>(&'a self, base: &'a str, protocol: DecisionProtocol) -> DecisionCall<'a> {
            DecisionCall {
                execution_id: Uuid::now_v7(),
                agent_name: Some("Test agent"),
                task: "List files",
                tool: "bash",
                capability: None,
                effect: None,
                connection: None,
                arguments: &self.args,
                cwd: None,
                base_url: base,
                credential: Some("test-key"),
                headers: &self.headers,
                protocol,
                model: "reviewer",
                timeout: Duration::from_secs(5),
                max_output_tokens: 64,
                policy: &self.policy,
            }
        }
    }

    #[tokio::test]
    async fn openai_compatible_response_is_parsed() {
        let base = serve(
            "/v1/chat/completions",
            json!({
                "choices": [{"message": {"content": "{\"decision\":\"allow\",\"reason\":\"read only\",\"risk\":\"low\"}"}}],
                "usage": {"total_tokens": 12}
            }),
        )
        .await;
        let fixture = Fixture::new();
        let result = request_decision(&fixture.call(&base, DecisionProtocol::OpenAiCompatible))
            .await
            .unwrap();
        assert_eq!(result.outcome, DecisionOutcome::Allow);
        assert_eq!(result.tokens, 12);
        assert_eq!(result.reason, "read only");
    }

    #[tokio::test]
    async fn system_one_response_is_parsed() {
        let base = serve(
            "/v1/systemone",
            json!({
                "answers": {"decision": {"choice": "deny", "reason": "destructive", "risk": "high"}},
                "usage": {"input_tokens": 7}
            }),
        )
        .await;
        let fixture = Fixture::new();
        let result = request_decision(&fixture.call(&base, DecisionProtocol::SystemOne))
            .await
            .unwrap();
        assert_eq!(result.outcome, DecisionOutcome::Deny);
        assert_eq!(result.tokens, 7);
        assert_eq!(result.reason, "destructive");
    }

    #[tokio::test]
    async fn invalid_model_output_is_an_error_and_payload_is_redacted() {
        let base = serve(
            "/v1/chat/completions",
            json!({"choices": [{"message": {"content": "maybe later"}}]}),
        )
        .await;
        let fixture = Fixture::new();
        assert!(
            request_decision(&fixture.call(&base, DecisionProtocol::OpenAiCompatible))
                .await
                .is_err()
        );
        assert_eq!(
            sanitize_for_model(&json!({"token": "abc", "nested": {"api_key": "x", "ok": 1}}))
                ["token"],
            "[redacted]"
        );
    }
    #[tokio::test]
    async fn provider_5xx_is_an_error() {
        let app = Router::new().route("/v1/chat/completions", post(failing_handler));
        let base = serve_raw(app).await;
        let fixture = Fixture::new();
        assert!(
            request_decision(&fixture.call(&base, DecisionProtocol::OpenAiCompatible))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn timeout_is_an_error() {
        let app = Router::new().route("/v1/chat/completions", post(slow_handler));
        let base = serve_raw(app).await;
        let fixture = Fixture::new();
        let mut call = fixture.call(&base, DecisionProtocol::OpenAiCompatible);
        call.timeout = Duration::from_millis(30);
        assert!(request_decision(&call).await.is_err());
    }

    /// A model that does what it is told: the one word when the request asks for one
    /// word, otherwise the JSON object the request describes.
    async fn obedient_handler(Json(body): Json<Value>) -> Json<Value> {
        let request = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|message| message["content"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let asks_json = ["\"decision\"", "\"risk\"", "\"reason\""]
            .iter()
            .all(|key| request.contains(key));
        let content = if asks_json && !request.contains("one word") {
            "{\"decision\":\"allow\",\"risk\":\"low\",\"reason\":\"lists files\"}"
        } else {
            "allow"
        };
        Json(json!({"choices": [{"message": {"content": content}}]}))
    }

    #[tokio::test]
    async fn a_model_that_follows_the_request_is_understood() {
        let app = Router::new().route("/v1/chat/completions", post(obedient_handler));
        let base = serve_raw(app).await;
        let fixture = Fixture::new();
        let result = request_decision(&fixture.call(&base, DecisionProtocol::OpenAiCompatible))
            .await
            .expect("the answer the request asks for is accepted");
        assert_eq!(result.outcome, DecisionOutcome::Allow);
        assert_eq!(result.risk, "low");
        assert_eq!(result.reason, "lists files");
    }

    #[tokio::test]
    async fn strict_schema_rejects_missing_risk_and_bad_decision() {
        assert!(parse_decision_json_or_word("{\"decision\":\"allow\",\"reason\":\"ok\"}").is_err());
        assert!(parse_decision_json_or_word(
            "{\"decision\":\"maybe\",\"risk\":\"low\",\"reason\":\"x\"}"
        )
        .is_err());
        assert!(parse_decision_json_or_word("allow").is_err());
        assert!(parse_decision_json_or_word("{\"decision\":\"ask\",\"risk\":\"medium\",\"reason\":\"review\",\"impact\":\"sends mail\"}").is_ok());
    }

    #[test]
    fn settings_validation_and_redaction_fail_closed() {
        let mut settings = AutoModeSettings::default();
        assert!(!settings.enabled);
        assert!(settings.validate().is_empty());
        settings.enabled = true;
        assert!(!settings.validate().is_empty());
        settings.provider_id = Some(Uuid::now_v7());
        settings.model = Some("reviewer".into());
        assert!(settings.validate().is_empty());
        settings.fallback = DecisionFallback::Deny;
        settings.enabled = false;
        assert!(settings.validate().is_empty());

        let redacted = sanitize_for_model(&json!({
            "command": "ls",
            "content": "secret file body",
            "nested": {"authorization": "Bearer x", "path": "src/main.rs"}
        }));
        assert_eq!(redacted["command"], "ls");
        assert_eq!(redacted["content"], "[redacted]");
        assert_eq!(redacted["nested"]["authorization"], "[redacted]");
        assert_eq!(redacted["nested"]["path"], "src/main.rs");
    }
}
