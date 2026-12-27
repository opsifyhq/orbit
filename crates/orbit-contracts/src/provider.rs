use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_domain::{HarnessKind, ValidationReport};

/// Provider families. New kinds extend this enum plus a config struct; unrelated
/// modules are unaffected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// Any endpoint implementing the OpenAI chat-completions shape.
    #[serde(rename = "openai_compatible")]
    OpenAiCompatible,
    /// Anthropic's native Messages API.
    Anthropic,
    /// Provider inventory and credentials owned by the harness (OpenCode Go, Claude Code).
    HarnessManaged,
}

impl ProviderKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "openai_compatible",
            Self::Anthropic => "anthropic",
            Self::HarnessManaged => "harness_managed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "openai_compatible" => Some(Self::OpenAiCompatible),
            "anthropic" => Some(Self::Anthropic),
            "harness_managed" => Some(Self::HarnessManaged),
            _ => None,
        }
    }
}

/// Explicit endpoint feature flags. "OpenAI-compatible" is not a guarantee. They describe
/// the endpoint; a run does not use them yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCompat {
    #[serde(default = "default_true")]
    pub chat_completions: bool,
    #[serde(default)]
    pub responses_api: bool,
    #[serde(default)]
    pub tools: bool,
    #[serde(default = "default_true")]
    pub streaming: bool,
    #[serde(default)]
    pub json_mode: bool,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub embeddings: bool,
    #[serde(default = "default_true")]
    pub models_endpoint: bool,
}

fn default_true() -> bool {
    true
}

impl Default for ProviderCompat {
    fn default() -> Self {
        Self {
            chat_completions: true,
            responses_api: false,
            tools: false,
            streaming: true,
            json_mode: false,
            vision: false,
            embeddings: false,
            models_endpoint: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenAiCompatibleConfig {
    pub base_url: String,
    pub model: String,
    /// Handle resolved by the backend secret store. Never a raw key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_ref: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Stored and returned. No harness gets them yet, so they do not change a run.
    #[serde(default)]
    pub request_params: serde_json::Value,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    #[serde(default)]
    pub compat: ProviderCompat,
    /// ORBIT metadata that is never sent to the endpoint, such as the model catalog
    /// (`settings.models`) that Test stores and model pickers read.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub settings: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnthropicConfig {
    #[serde(default = "default_anthropic_base_url")]
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_ref: Option<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    /// ORBIT metadata that is never sent to the endpoint, such as the model catalog
    /// (`settings.models`) that Test stores and model pickers read.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub settings: serde_json::Value,
}

fn default_anthropic_base_url() -> String {
    "https://api.anthropic.com/v1".into()
}

/// Wire protocol a platform-resolved endpoint speaks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelProtocol {
    #[default]
    OpenAiCompatible,
    AnthropicMessages,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HarnessManagedConfig {
    pub harness: HarnessKind,
    /// Provider name as understood by the harness (e.g. `opencode-go`). Not validated
    /// against a hardcoded inventory.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub secret_ref: Option<String>,
    #[serde(default)]
    pub settings: serde_json::Value,
}

/// The endpoint a provider config sends model requests to, after defaults: the
/// `baseUrl` of an OpenAI-compatible or Anthropic config (Anthropic's public API when
/// left out). `None` for a harness-managed provider, whose endpoint the harness owns, and
/// for a config that does not parse.
pub fn provider_endpoint(kind: ProviderKind, config: &serde_json::Value) -> Option<String> {
    match kind {
        ProviderKind::OpenAiCompatible => {
            serde_json::from_value::<OpenAiCompatibleConfig>(config.clone())
                .ok()
                .map(|c| c.base_url)
        }
        ProviderKind::Anthropic => serde_json::from_value::<AnthropicConfig>(config.clone())
            .ok()
            .map(|c| c.base_url),
        ProviderKind::HarnessManaged => None,
    }
}

/// Checks shared by the endpoint kinds. `baseUrl` is a prefix that request paths such as
/// `/models` are appended to, and it is returned by the API: it must be an absolute
/// http(s) URL with a host and nothing else in its authority (a key in `user:key@` would
/// be stored and shown in plain text), no query or fragment (an appended path would land
/// inside them) and no trailing slash.
fn check_endpoint(report: &mut ValidationReport, base_url: &str, model: &str) {
    let authority = base_url
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""));
    match url::Url::parse(base_url) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && authority.is_some() => {
            let authority = authority.unwrap_or("");
            if authority.contains('@') {
                report.push(
                    "baseUrl",
                    "must not contain credentials; configure the API key as a credential",
                );
            } else if authority.is_empty() {
                report.push("baseUrl", "must name a host");
            }
            if url.query().is_some() {
                report.push("baseUrl", "must not contain a query string");
            }
            if url.fragment().is_some() {
                report.push("baseUrl", "must not contain a fragment");
            }
        }
        _ => report.push("baseUrl", "must be an http(s) URL"),
    }
    if base_url.ends_with('/') {
        report.push("baseUrl", "must not end with a slash");
    }
    if model.trim().is_empty() {
        report.push("model", "model id is required");
    }
}

/// Header names (normalised: lowercase, no `-`/`_`) that end in `key` but name no
/// credential: idempotency and cache keys.
const NON_SECRET_KEY_HEADERS: [&str; 4] =
    ["idempotencykey", "xidempotencykey", "cachekey", "xcachekey"];

/// A header name that carries a credential: one the export redaction rule
/// ([`crate::portable::sensitive_key`]) names, so what passes also survives an export
/// round trip, and the API-gateway and auth headers it does not, such as
/// `Ocp-Apim-Subscription-Key`, `X-Functions-Key`, `X-Auth-Key` (any name ending in
/// `key`, except idempotency and cache keys) or `Helicone-Auth` (ending in `auth`).
fn credential_header(name: &str) -> bool {
    let normalized = name.to_ascii_lowercase().replace(['-', '_'], "");
    crate::portable::sensitive_key(name)
        || (normalized.ends_with("key") && !NON_SECRET_KEY_HEADERS.contains(&normalized.as_str()))
        || normalized.ends_with("auth")
        || normalized.contains("subscriptionkey")
        || normalized.contains("authkey")
}

/// Whether `stored` (a provider's stored config) already has header `name` (compared
/// case-insensitively, as HTTP does) with this `value`.
fn stored_header(stored: Option<&serde_json::Value>, name: &str, value: &str) -> bool {
    stored
        .and_then(|config| config.get("headers"))
        .and_then(serde_json::Value::as_object)
        .is_some_and(|headers| {
            headers.iter().any(|(stored_name, stored_value)| {
                stored_name.eq_ignore_ascii_case(name) && stored_value.as_str() == Some(value)
            })
        })
}

/// The path of the first request parameter that holds a credential: a key whose value an
/// export would drop ([`crate::portable::stripped_on_export`]), or text that looks like a
/// key under any name, at any depth. Flags and known token parameters under such a name
/// (`skip_special_tokens`, `stop_token_ids`) are model parameters, not credentials.
fn credential_param(value: &serde_json::Value) -> Option<String> {
    fn find(value: &serde_json::Value, path: &str) -> Option<String> {
        match value {
            serde_json::Value::Object(map) => map.iter().find_map(|(key, value)| {
                let path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                if crate::portable::stripped_on_export(key, value) {
                    Some(path)
                } else {
                    find(value, &path)
                }
            }),
            serde_json::Value::Array(items) => items
                .iter()
                .enumerate()
                .find_map(|(index, item)| find(item, &format!("{path}[{index}]"))),
            serde_json::Value::String(text) if crate::portable::secret_like_value(text) => {
                Some(path.to_owned())
            }
            _ => None,
        }
    }
    find(value, "")
}

fn check_output_limit(report: &mut ValidationReport, limit: Option<u32>) {
    if limit == Some(0) {
        report.push("maxOutputTokens", "must be >= 1");
    }
}

/// `settings` are stored in plain text and returned by the API like the rest of the config.
/// Settings that are stored already and unchanged pass, as a stored header does.
fn check_settings(
    report: &mut ValidationReport,
    config: &serde_json::Value,
    stored: Option<&serde_json::Value>,
) {
    let Some(settings) = config.get("settings") else {
        return;
    };
    if stored.and_then(|stored| stored.get("settings")) == Some(settings) {
        return;
    }
    if let Some(path) = credential_param(settings) {
        report.push(
            "settings",
            format!(
                "{} looks like a credential; settings are stored in plain text and returned by \
                 the API, so remove it and set the provider's credential instead",
                if path.is_empty() {
                    "settings".into()
                } else {
                    path
                }
            ),
        );
    }
}

/// Validate a provider configuration document for the given kind.
pub fn validate_provider_config(
    kind: ProviderKind,
    config: &serde_json::Value,
) -> ValidationReport {
    validate_provider_config_update(kind, config, None)
}

/// [`validate_provider_config`] for an update of a provider whose config is `stored`: a
/// credential-like header that is stored with the same value passes, so a provider saved
/// before its header name was refused can still be saved. A new or changed one is refused.
pub fn validate_provider_config_update(
    kind: ProviderKind,
    config: &serde_json::Value,
    stored: Option<&serde_json::Value>,
) -> ValidationReport {
    let mut report = ValidationReport::default();
    match kind {
        ProviderKind::OpenAiCompatible => {
            match serde_json::from_value::<OpenAiCompatibleConfig>(config.clone()) {
                Ok(parsed) => {
                    check_endpoint(&mut report, &parsed.base_url, &parsed.model);
                    if let Some(window) = parsed.context_window {
                        if window < 128 {
                            report.push("contextWindow", "must be >= 128");
                        }
                    }
                    check_output_limit(&mut report, parsed.max_output_tokens);
                    check_settings(&mut report, config, stored);
                    for (name, value) in &parsed.headers {
                        // The config is returned by the API and exported: a credential in
                        // a header would leak. The provider's own credential is sent only
                        // as `Authorization: Bearer`; a gateway that wants it under
                        // another header name cannot be given it yet.
                        if (credential_header(name) || crate::portable::secret_like_value(value))
                            && !stored_header(stored, name, value)
                        {
                            report.push(
                                "headers",
                                format!(
                                    "{name} looks like a credential; headers are stored in plain text and \
                                     returned by the API, so remove it. ORBIT sends the provider's \
                                     credential only as Authorization: Bearer, not under another header name"
                                ),
                            );
                        }
                    }
                    if let Some(path) = credential_param(&parsed.request_params) {
                        let name = if path.is_empty() {
                            "requestParams".into()
                        } else {
                            path
                        };
                        report.push(
                            "requestParams",
                            format!(
                                "{name} looks like a credential; request parameters are stored in plain \
                                 text and returned by the API, so remove it. ORBIT sends the provider's \
                                 credential only as Authorization: Bearer"
                            ),
                        );
                    }
                }
                Err(err) => {
                    report.push("config", format!("invalid OpenAI-compatible config: {err}"))
                }
            }
        }
        ProviderKind::Anthropic => {
            match serde_json::from_value::<AnthropicConfig>(config.clone()) {
                Ok(parsed) => {
                    check_endpoint(&mut report, &parsed.base_url, &parsed.model);
                    if parsed.context_window.is_some_and(|window| window < 128) {
                        report.push("contextWindow", "must be >= 128");
                    }
                    check_output_limit(&mut report, parsed.max_output_tokens);
                    check_settings(&mut report, config, stored);
                }
                Err(err) => report.push("config", format!("invalid Anthropic config: {err}")),
            }
        }
        ProviderKind::HarnessManaged => {
            match serde_json::from_value::<HarnessManagedConfig>(config.clone()) {
                Ok(parsed) => {
                    if let Some(provider) = &parsed.provider {
                        if provider.trim().is_empty() {
                            report.push("provider", "provider name must not be empty");
                        }
                    }
                    check_settings(&mut report, config, stored);
                }
                Err(err) => report.push("config", format!("invalid harness-managed config: {err}")),
            }
        }
    }
    report
}

/// How the agent selected its model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "management", rename_all = "snake_case")]
pub enum ModelSelection {
    /// Harness owns the model inventory and credentials.
    Harness {
        provider: Option<String>,
        model: Option<String>,
    },
    /// ORBIT resolves a configured provider into an endpoint.
    Platform {
        provider_id: Uuid,
        provider_name: String,
        model: String,
    },
}

/// Plaintext credential lease. `Debug` is redacted, serialization is refused.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretLease {
    pub secret_ref: String,
    value: String,
}

impl SecretLease {
    pub fn new(secret_ref: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            secret_ref: secret_ref.into(),
            value: value.into(),
        }
    }

    /// Exposes the credential. Only for injection into an isolated harness process.
    pub fn expose(&self) -> &str {
        &self.value
    }
}

impl fmt::Debug for SecretLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretLease")
            .field("secret_ref", &self.secret_ref)
            .field("value", &"<redacted>")
            .finish()
    }
}

impl serde::Serialize for SecretLease {
    fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom(
            "SecretLease must never be serialized",
        ))
    }
}

/// Endpoint handed to a harness that can consume an OpenAI-compatible API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelEndpoint {
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub protocol: ModelProtocol,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub request_params: serde_json::Value,
    #[serde(default)]
    pub compat: ProviderCompat,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
}

/// Fully resolved model selection for one execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedModel {
    pub selection: ModelSelection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<ModelEndpoint>,
    #[serde(skip, default)]
    pub credential: Option<SecretLease>,
}

impl ResolvedModel {
    pub fn harness_managed(provider: Option<String>, model: Option<String>) -> Self {
        Self {
            selection: ModelSelection::Harness { provider, model },
            endpoint: None,
            credential: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_endpoint_applies_the_default() {
        assert_eq!(
            provider_endpoint(
                ProviderKind::Anthropic,
                &serde_json::json!({ "model": "m" })
            )
            .as_deref(),
            Some("https://api.anthropic.com/v1")
        );
        assert_eq!(
            provider_endpoint(
                ProviderKind::OpenAiCompatible,
                &serde_json::json!({ "baseUrl": "https://llm.site.example/v1", "model": "m" })
            )
            .as_deref(),
            Some("https://llm.site.example/v1")
        );
        assert_eq!(
            provider_endpoint(
                ProviderKind::HarnessManaged,
                &serde_json::json!({ "harness": "opencode" })
            ),
            None
        );
    }

    #[test]
    fn endpoint_configs_keep_the_model_catalog() {
        // Test on a saved provider stores the discovered models here; an edit that sends
        // the stored config back must still validate.
        for (kind, config) in [
            (
                ProviderKind::OpenAiCompatible,
                serde_json::json!({
                    "baseUrl": "https://gateway.example.com/v1",
                    "model": "qwen",
                    "settings": { "models": ["qwen", "llama"] }
                }),
            ),
            (
                ProviderKind::Anthropic,
                serde_json::json!({
                    "model": "claude-sonnet-4-5",
                    "settings": { "models": ["claude-sonnet-4-5"] }
                }),
            ),
        ] {
            let report = validate_provider_config(kind, &config);
            assert!(report.is_valid(), "{kind:?}: {report:?}");
        }
        let unknown =
            serde_json::json!({ "baseUrl": "https://g.example/v1", "model": "q", "extra": 1 });
        assert!(!validate_provider_config(ProviderKind::OpenAiCompatible, &unknown).is_valid());
    }

    #[test]
    fn rejects_secret_headers() {
        let config = serde_json::json!({
            "baseUrl": "https://gateway.example.com/v1",
            "model": "qwen",
            "headers": { "Authorization": "Bearer leaked" }
        });
        let report = validate_provider_config(ProviderKind::OpenAiCompatible, &config);
        assert!(!report.is_valid());
    }

    #[test]
    fn rejects_every_credential_header() {
        for header in [
            "Authorization",
            "x-api-key",
            "api-key",
            "x-goog-api-key",
            "Proxy-Authorization",
            "Cookie",
            "X-Auth-Token",
        ] {
            let config = serde_json::json!({
                "baseUrl": "https://gateway.example.com/v1",
                "model": "qwen",
                "headers": { header: "value" }
            });
            let report = validate_provider_config(ProviderKind::OpenAiCompatible, &config);
            assert!(
                report.issues.iter().any(|issue| issue.path == "headers"),
                "{header} must be refused: {report:?}"
            );
        }
        let secret_value = serde_json::json!({
            "baseUrl": "https://gateway.example.com/v1",
            "model": "qwen",
            "headers": { "X-Custom": "sk-live-value" }
        });
        assert!(
            !validate_provider_config(ProviderKind::OpenAiCompatible, &secret_value).is_valid()
        );
        let plain = serde_json::json!({
            "baseUrl": "https://gateway.example.com/v1",
            "model": "qwen",
            "headers": { "X-Tenant": "orbit", "OpenAI-Organization": "org-1" }
        });
        let report = validate_provider_config(ProviderKind::OpenAiCompatible, &plain);
        assert!(report.is_valid(), "{report:?}");
    }

    /// API-gateway and auth headers that the export redaction rule alone does not
    /// name are credentials too; ordinary request headers stay allowed.
    #[test]
    fn refuses_gateway_key_headers_and_keeps_plain_ones() {
        let hex = "0123456789abcdef0123456789abcdef";
        for header in [
            "Ocp-Apim-Subscription-Key",
            "X-Auth-Key",
            "X-Functions-Key",
            "X-Portkey-Virtual-Key",
            "x-subscription-key-id",
            "Helicone-Auth",
        ] {
            let config = serde_json::json!({
                "baseUrl": "https://gateway.example.com/v1",
                "model": "qwen",
                "headers": { header: hex }
            });
            let report = validate_provider_config(ProviderKind::OpenAiCompatible, &config);
            assert!(
                report.issues.iter().any(|issue| issue.path == "headers"),
                "{header} must be refused: {report:?}"
            );
        }
        let plain = serde_json::json!({
            "baseUrl": "https://gateway.example.com/v1",
            "model": "qwen",
            "headers": {
                "anthropic-version": "2023-06-01",
                "anthropic-beta": "tools-2024-04-04",
                "OpenAI-Organization": "org-1",
                "OpenAI-Project": "proj_1",
                "X-Tenant": "orbit",
                "HTTP-Referer": "https://orbit.example.com",
                "X-Title": "ORBIT",
                "X-Auth-Email": "ops@example.com"
            }
        });
        let report = validate_provider_config(ProviderKind::OpenAiCompatible, &plain);
        assert!(report.is_valid(), "{report:?}");
    }

    /// Idempotency and cache keys end in `key` but are not credentials; the refusal says
    /// what ORBIT can do instead of promising a credential option for the header.
    #[test]
    fn non_secret_key_headers_pass_and_the_refusal_names_no_missing_option() {
        let config = |headers: serde_json::Value| {
            serde_json::json!({
                "baseUrl": "https://gateway.example.com/v1",
                "model": "qwen",
                "headers": headers
            })
        };
        for header in [
            "Idempotency-Key",
            "X-Idempotency-Key",
            "Cache-Key",
            "X-Cache-Key",
        ] {
            let report = validate_provider_config(
                ProviderKind::OpenAiCompatible,
                &config(serde_json::json!({ header: "run-42" })),
            );
            assert!(report.is_valid(), "{header}: {report:?}");
        }
        let report = validate_provider_config(
            ProviderKind::OpenAiCompatible,
            &config(serde_json::json!({ "Helicone-Auth": "Bearer abc" })),
        );
        let message = &report.issues[0].message;
        assert!(message.starts_with("Helicone-Auth "), "{message}");
        assert!(message.contains("Authorization: Bearer"), "{message}");
        assert!(
            !message.contains("must be configured as a credential"),
            "{message}"
        );
    }

    /// A provider saved before a header name was refused keeps it: an update may carry
    /// the stored header unchanged. A new credential header, or a changed value, is still
    /// refused.
    #[test]
    fn an_update_keeps_a_stored_credential_header_unchanged() {
        let config = |headers: serde_json::Value| {
            serde_json::json!({
                "baseUrl": "https://gateway.example.com/v1",
                "model": "qwen",
                "headers": headers
            })
        };
        let stored = config(serde_json::json!({ "Ocp-Apim-Subscription-Key": "0123abcd" }));
        let kind = ProviderKind::OpenAiCompatible;
        for (headers, valid) in [
            (
                serde_json::json!({ "Ocp-Apim-Subscription-Key": "0123abcd" }),
                true,
            ),
            (
                serde_json::json!({ "ocp-apim-subscription-key": "0123abcd" }),
                true,
            ),
            (
                serde_json::json!({ "Ocp-Apim-Subscription-Key": "0123abcd", "X-Tenant": "a" }),
                true,
            ),
            (
                serde_json::json!({ "Ocp-Apim-Subscription-Key": "changed" }),
                false,
            ),
            (serde_json::json!({ "X-Functions-Key": "0123abcd" }), false),
        ] {
            let report =
                validate_provider_config_update(kind, &config(headers.clone()), Some(&stored));
            assert_eq!(report.is_valid(), valid, "{headers}: {report:?}");
        }
        // A new provider gets no such allowance.
        assert!(!validate_provider_config(kind, &stored).is_valid());
    }

    /// Request parameters are stored in the config and returned by the API, like
    /// headers: what an export would drop as a credential is refused, at any depth. Token
    /// budgets, counts, flags and known token parameters stay allowed.
    #[test]
    fn refuses_credentials_in_request_params() {
        for params in [
            serde_json::json!({ "api_key": "abc123" }),
            serde_json::json!({ "extra_body": { "access_token": "abc123" } }),
            serde_json::json!({ "auth": [{ "password": "hunter2" }] }),
            serde_json::json!({ "apiKey": { "value": "abc123" } }),
            serde_json::json!({ "metadata": { "note": "sk-live-value" } }),
            // A number can be a credential too; an export would drop it.
            serde_json::json!({ "password": 12345678 }),
            serde_json::json!({ "extra_body": { "apiKey": 1234567890 } }),
        ] {
            let report = validate_provider_config(
                ProviderKind::OpenAiCompatible,
                &serde_json::json!({
                    "baseUrl": "https://gateway.example.com/v1",
                    "model": "qwen",
                    "requestParams": params.clone()
                }),
            );
            assert!(
                report
                    .issues
                    .iter()
                    .all(|issue| !issue.message.contains("must be configured as a credential")),
                "{params}: the refusal promises no credential option: {report:?}"
            );
            let config = serde_json::json!({
                "baseUrl": "https://gateway.example.com/v1",
                "model": "qwen",
                "requestParams": params
            });
            let report = validate_provider_config(ProviderKind::OpenAiCompatible, &config);
            assert!(
                report
                    .issues
                    .iter()
                    .any(|issue| issue.path == "requestParams"),
                "{params} must be refused: {report:?}"
            );
        }
        let plain = serde_json::json!({
            "baseUrl": "https://gateway.example.com/v1",
            "model": "qwen",
            "requestParams": {
                "max_tokens": 4096,
                "max_completion_tokens": 2048,
                "temperature": 0.2,
                "reasoning_effort": "high",
                "thinking": { "type": "enabled", "budget_tokens": 1024 },
                "skip_special_tokens": false,
                "stop_token_ids": [128001, 128009],
                "eos_token_id": 2,
                "min_tokens": 1,
                "max_new_tokens": 512,
                "min_new_tokens": 1,
                "max_tokens_to_sample": 512,
                "max_thinking_tokens": 1024,
                "top_n_tokens": 5,
                "truncate_prompt_tokens": 8192,
                "stop": ["</answer>"]
            }
        });
        let report = validate_provider_config(ProviderKind::OpenAiCompatible, &plain);
        assert!(report.is_valid(), "{report:?}");
    }

    #[test]
    fn base_url_must_be_a_plain_endpoint() {
        for kind in [ProviderKind::OpenAiCompatible, ProviderKind::Anthropic] {
            for base_url in [
                "https://user:key@gateway.example.com/v1",
                "https://:key@gateway.example.com/v1",
                "https://key@gateway.example.com/v1",
                "https://@gateway.example.com/v1",
                "https://gateway.example.com/v1?key=secret",
                "https://gateway.example.com/v1#frag",
                "https:///v1",
                "https://",
                "ftp://gateway.example.com/v1",
                "gateway.example.com/v1",
                "https://gateway.example.com/v1/",
            ] {
                let config = serde_json::json!({ "baseUrl": base_url, "model": "m" });
                let report = validate_provider_config(kind, &config);
                assert!(
                    report.issues.iter().any(|issue| issue.path == "baseUrl"),
                    "{kind:?} must refuse {base_url}: {report:?}"
                );
            }
            for base_url in [
                "https://gateway.example.com/v1",
                "http://127.0.0.1:8000/v1",
                "http://[::1]:8000",
                "https://gateway.example.com",
            ] {
                let config = serde_json::json!({ "baseUrl": base_url, "model": "m" });
                let report = validate_provider_config(kind, &config);
                assert!(report.is_valid(), "{kind:?} {base_url}: {report:?}");
            }
        }
    }

    /// `settings` is stored in plain text and returned like `requestParams`; a value that is
    /// already stored may stay, so an older provider can still be saved.
    #[test]
    fn refuses_credentials_in_settings_and_a_zero_output_limit() {
        for (kind, config) in [
            (
                ProviderKind::HarnessManaged,
                serde_json::json!({ "harness": "opencode", "provider": "acme" }),
            ),
            (
                ProviderKind::OpenAiCompatible,
                serde_json::json!({ "baseUrl": "https://gateway.example.com/v1", "model": "qwen" }),
            ),
            (
                ProviderKind::Anthropic,
                serde_json::json!({ "model": "claude" }),
            ),
        ] {
            let mut held = config.clone();
            held["settings"] = serde_json::json!({ "apiKey": "abc123" });
            let report = validate_provider_config(kind, &held);
            assert!(
                report.issues.iter().any(|issue| issue.path == "settings"),
                "{kind:?}: {report:?}"
            );
            assert!(!format!("{report:?}").contains("abc123"));
            let report = validate_provider_config_update(kind, &held, Some(&held));
            assert!(report.is_valid(), "{kind:?}: {report:?}");

            if kind != ProviderKind::HarnessManaged {
                let mut none = config.clone();
                none["maxOutputTokens"] = serde_json::json!(0);
                let report = validate_provider_config(kind, &none);
                assert!(
                    report
                        .issues
                        .iter()
                        .any(|issue| issue.path == "maxOutputTokens"),
                    "{kind:?}: {report:?}"
                );
            }
        }
    }

    #[test]
    fn accepts_custom_endpoint() {
        let config = serde_json::json!({
            "baseUrl": "http://inference.example.test:8000/v1",
            "model": "qwen3-coder",
            "contextWindow": 32768,
            "compat": { "tools": false }
        });
        let report = validate_provider_config(ProviderKind::OpenAiCompatible, &config);
        assert!(report.is_valid(), "{report:?}");
    }

    #[test]
    fn accepts_anthropic_native_provider() {
        let config = serde_json::json!({
            "baseUrl": "https://api.anthropic.com/v1",
            "model": "claude-sonnet-4-5"
        });
        let report = validate_provider_config(ProviderKind::Anthropic, &config);
        assert!(report.is_valid(), "{report:?}");
        assert_eq!(
            ProviderKind::parse("anthropic"),
            Some(ProviderKind::Anthropic)
        );
    }

    #[test]
    fn anthropic_defaults_base_url_and_requires_model() {
        let report =
            validate_provider_config(ProviderKind::Anthropic, &serde_json::json!({ "model": "" }));
        assert!(!report.is_valid());
    }

    #[test]
    fn secret_lease_is_redacted() {
        let lease = SecretLease::new("provider/abc", "sk-secret");
        assert!(!format!("{lease:?}").contains("sk-secret"));
    }
}
