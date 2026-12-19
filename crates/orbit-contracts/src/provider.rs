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

/// Explicit endpoint feature flags. "OpenAI-compatible" is not a guarantee.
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

/// Validate a provider configuration document for the given kind.
pub fn validate_provider_config(
    kind: ProviderKind,
    config: &serde_json::Value,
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
                    for (name, value) in &parsed.headers {
                        // The config is returned by the API and exported: a credential in
                        // a header would leak. `sensitive_key` is the export redaction
                        // rule, so what passes here also survives an export round trip.
                        if crate::portable::sensitive_key(name)
                            || crate::portable::secret_like_value(value)
                        {
                            report.push(
                                "headers",
                                format!("{name} must be configured as a credential, not a header"),
                            );
                        }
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
