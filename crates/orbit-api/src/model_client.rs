//! One-shot, tool-free model calls used by the composer and self-learning optimizer.

use std::time::Duration;

use orbit_contracts::ProviderKind;
use orbit_store::Provider;
use serde_json::{json, Value};

use crate::state::AppState;

#[derive(Debug, Clone)]
pub struct ModelReply {
    pub text: String,
    pub tokens: i64,
    pub latency_ms: u64,
    pub request_id: Option<String>,
    pub protocol: &'static str,
}

pub async fn call_model(
    state: &AppState,
    provider: &Provider,
    model: &str,
    system: &str,
    user: &str,
    timeout_seconds: u64,
    max_output_tokens: u32,
) -> Result<ModelReply, String> {
    let kind =
        ProviderKind::parse(&provider.kind).ok_or_else(|| "unknown provider kind".to_string())?;
    if kind == ProviderKind::HarnessManaged {
        return Err("harness-managed providers are not directly callable by ORBIT".into());
    }
    if !provider.enabled {
        return Err("provider is disabled".into());
    }
    let base = provider
        .config
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .trim_end_matches('/');
    if base.is_empty() {
        return Err("provider has no baseUrl".into());
    }
    // A credential that is missing or cannot be read stops the call: sent without it,
    // the request would only come back as a 401 that hides the cause.
    let credential = match &provider.secret_ref {
        Some(reference) => match state.store.get_secret_value(reference).await {
            Ok(Some(value)) => Some(value.expose().to_string()),
            Ok(None) => {
                tracing::warn!(provider_id = %provider.id, "model provider credential is missing from the secret store");
                return Err("provider credential is missing".into());
            }
            Err(error) => {
                tracing::warn!(provider_id = %provider.id, %error, "model provider credential could not be read");
                return Err("provider credential could not be read".into());
            }
        },
        None => None,
    };
    let (url, body, protocol) = match kind {
        ProviderKind::OpenAiCompatible => (
            format!("{base}/chat/completions"),
            json!({
                "model": model,
                "temperature": 0,
                "max_tokens": max_output_tokens,
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": user}
                ]
            }),
            "openai_compatible",
        ),
        ProviderKind::Anthropic => (
            format!("{base}/messages"),
            json!({
                "model": model,
                "temperature": 0,
                "max_tokens": max_output_tokens,
                "system": system,
                "messages": [{"role": "user", "content": user}]
            }),
            "anthropic",
        ),
        ProviderKind::HarnessManaged => unreachable!(),
    };
    orbit_security::check_outbound_url(&url, &state.outbound)
        .await
        .map_err(|error| format!("endpoint refused ({})", error.category()))?;
    let client = orbit_security::guarded_client_with_policy(
        Duration::from_secs(timeout_seconds.clamp(2, 120)),
        state.outbound.clone(),
    );
    let started = std::time::Instant::now();
    let mut request = client.post(&url).json(&body);
    if let Some(credential) = credential.as_deref() {
        request = if kind == ProviderKind::Anthropic {
            request
                .header("x-api-key", credential)
                .header("anthropic-version", "2023-06-01")
        } else {
            request.bearer_auth(credential)
        };
    }
    for (name, value) in provider
        .config
        .get("headers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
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
    let request_id = response
        .headers()
        .get("x-request-id")
        .or_else(|| response.headers().get("request-id"))
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let raw = orbit_security::body::text(response)
        .await
        .map_err(|error| format!("failed to read response: {error}"))?;
    if !status.is_success() {
        return Err(format!("endpoint returned status {}", status.as_u16()));
    }
    let value: Value =
        serde_json::from_str(&raw).map_err(|_| "endpoint returned invalid JSON".to_string())?;
    let text = if kind == ProviderKind::Anthropic {
        value
            .get("content")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|part| {
                        (part.get("type").and_then(Value::as_str) == Some("text"))
                            .then(|| part.get("text").and_then(Value::as_str))
                            .flatten()
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    } else {
        value
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    if text.trim().is_empty() {
        return Err("model returned no text".into());
    }
    Ok(ModelReply {
        text,
        tokens: usage_tokens(&value),
        latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        request_id,
        protocol,
    })
}

/// Tokens a provider reports for one call: `usage.total_tokens`, or input plus output
/// tokens; 0 when it reports none.
pub(crate) fn usage_tokens(value: &Value) -> i64 {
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

/// Remove NUL, truncate long strings, and redact credential-looking object keys before
/// user-provided composer/optimizer data reaches a one-shot model.
pub fn sanitize_for_model(value: &Value) -> Value {
    sanitize(value, &[], 8_000)
}

/// [`sanitize_for_model`], which also redacts keys that contain one of `also` and keeps at
/// most `max_chars` of a string.
pub(crate) fn sanitize(value: &Value, also: &[&str], max_chars: usize) -> Value {
    fn walk(value: &Value, also: &[&str], max_chars: usize, depth: usize) -> Value {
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
                        ]
                        .iter()
                        .chain(also)
                        .any(|needle| normalized.contains(needle));
                        let sanitized = if sensitive {
                            Value::String("[redacted]".into())
                        } else {
                            walk(value, also, max_chars, depth + 1)
                        };
                        (key.clone(), sanitized)
                    })
                    .collect(),
            ),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|item| walk(item, also, max_chars, depth + 1))
                    .collect(),
            ),
            Value::String(text) => Value::String(truncate(&text.replace('\0', " "), max_chars)),
            other => other.clone(),
        }
    }
    walk(value, also, max_chars, 0)
}

pub(crate) fn truncate(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_string()
    } else {
        value.chars().take(max_chars).collect::<String>() + "…[truncated]"
    }
}

pub fn extract_json_text(text: &str) -> Result<Value, String> {
    let trimmed = text.trim();
    let unfenced = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|value| value.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(trimmed);
    serde_json::from_str(unfenced).map_err(|_| "model did not return valid JSON".into())
}
