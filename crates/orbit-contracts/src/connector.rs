use serde::{Deserialize, Serialize};

use orbit_domain::CapabilityEffect;

/// Tool event messages paired by writeId. Persist the start before network I/O.
/// Missing confirmation requires inspection, even after a worker restart.
pub const GITHUB_WRITE_START: &str = "GitHub write started; verify remote state if unconfirmed";
pub const GITHUB_WRITE_OK: &str = "GitHub write confirmed";

/// A pulls.create receipt may carry the exact URL returned by GitHub. Never
/// forward arbitrary response text, credentials, query strings or foreign links.
/// This is [`github_pull_url_on`] for github.com.
pub fn github_pull_url<'a>(repository: &str, url: &'a str) -> Option<&'a str> {
    github_pull_url_on("https://api.github.com", repository, url)
}

/// `url` when it is exactly `<instance>/<owner>/<repo>/pull/<number>` on the instance
/// behind a GitHub connection's API base, as [`orbit_domain::work::CodeHost::from_api_base`]
/// reads it: `https://api.github.com` is `https://github.com`, a GitHub Enterprise Server's
/// `https://host/api/v3` is `https://host`. `None` for any other link, and for a base that
/// is not a plain http(s) API URL.
pub fn github_pull_url_on<'a>(api_base: &str, repository: &str, url: &'a str) -> Option<&'a str> {
    let (owner, repo) = repository.split_once('/')?;
    for part in [owner, repo] {
        if matches!(part, "" | "." | "..")
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return None;
        }
    }
    let instance = orbit_domain::work::CodeHost::from_api_base(
        orbit_domain::work::CodeHostKind::Github,
        api_base,
    )
    .ok()?;
    let number = url.rsplit_once('/')?.1.parse::<u64>().ok()?;
    (number > 0
        && url.eq_ignore_ascii_case(&format!("{}/{repository}/pull/{number}", instance.origin)))
    .then_some(url)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    /// snake_case would make this `o_auth2`; manifests and clients use `oauth2`. Rows
    /// stored with the old spelling still read.
    #[serde(rename = "oauth2", alias = "o_auth2")]
    OAuth2,
    ApiToken,
    Basic,
    HmacWebhook,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityDescriptor {
    /// Stable capability id: `resource.action`, e.g. `issues.create`.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub effect: CapabilityEffect,
    #[serde(default)]
    pub input_schema: serde_json::Value,
    #[serde(default)]
    pub output_schema: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorManifest {
    pub slug: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub auth: Vec<AuthMethod>,
    #[serde(default)]
    pub webhooks: bool,
    #[serde(default)]
    pub capabilities: Vec<CapabilityDescriptor>,
    /// JSON schema for connection configuration.
    #[serde(default)]
    pub config_schema: serde_json::Value,
    #[serde(default)]
    pub docs_url: Option<String>,
    /// Built-in connectors ship with ORBIT and cannot be deleted.
    #[serde(default)]
    pub builtin: bool,
}

impl ConnectorManifest {
    pub fn capability(&self, id: &str) -> Option<&CapabilityDescriptor> {
        self.capabilities.iter().find(|c| c.id == id)
    }
}

/// JSON Schema for the arguments of the built-in X `posts.create` capability.
///
/// Both the connector manifest (what the UI advertises) and the tool broker (what the
/// harness may actually call) use this schema so the two cannot drift. Posting needs a
/// user-context token; app-only bearer tokens can search but cannot create posts.
/// A reply may be expressed as `replyTo` or as `reply.in_reply_to_tweet_id`.
pub fn x_posts_create_input_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "text": {
                "type": "string",
                "minLength": 1,
                "maxLength": 280,
                "description": "Post text, at most 280 X-weighted characters (URLs count as 23)."
            },
            "replyTo": {
                "type": "string",
                "pattern": "^[0-9]{1,19}$",
                "description": "Tweet ID to reply to; alternative to reply.in_reply_to_tweet_id."
            },
            "reply": {
                "type": "object",
                "properties": {
                    "in_reply_to_tweet_id": {
                        "type": "string",
                        "pattern": "^[0-9]{1,19}$"
                    }
                }
            }
        },
        "required": ["text"]
    })
}

/// Shared policy decision for broker calls and pre-run estimates. The caller scopes
/// grants to one connection. Concrete arguments must be checked again at invocation.
pub fn connector_decision(
    level: orbit_domain::AutonomyLevel,
    approval: orbit_domain::ApprovalMode,
    grants: &[orbit_domain::GrantedCapability],
    rules: &[orbit_domain::ToolPolicyRule],
    call: &orbit_domain::ToolCall,
) -> orbit_domain::ToolPolicyOutcome {
    let platform = match (call.capability.as_deref(), call.effect) {
        (Some(capability), Some(effect)) => {
            orbit_domain::evaluate_capability(level, approval, capability, effect, grants)
        }
        _ => orbit_domain::PolicyDecision::Deny,
    };
    orbit_domain::evaluate_tool_call(platform, platform, rules, call)
}

/// Explicit target for the provider-free GitHub guide on a mock worker.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IssueLookup {
    pub connection_id: uuid::Uuid,
    pub owner: String,
    pub repo: String,
    pub number: std::num::NonZeroU32,
}

/// The same guide for GitLab (#703): one issue of one project, read through the
/// connection's own instance. `project` is the project's full path.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitlabIssueLookup {
    pub connection_id: uuid::Uuid,
    pub project: String,
    pub number: std::num::NonZeroU32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_urls_are_confirmed_on_the_connection_instance() {
        let dotcom = "https://github.com/Acme/app/pull/42";
        let ghe = "https://ghe.example/acme/app/pull/42";
        for base in ["https://api.github.com", "https://api.github.com/"] {
            assert_eq!(github_pull_url_on(base, "acme/app", dotcom), Some(dotcom));
            assert_eq!(github_pull_url_on(base, "acme/app", ghe), None);
        }
        for base in [
            "https://ghe.example/api/v3",
            "https://ghe.example/api/v3/",
            "https://GHE.example:443/api/v3",
        ] {
            assert_eq!(
                github_pull_url_on(base, "acme/app", ghe),
                Some(ghe),
                "{base}"
            );
            assert_eq!(github_pull_url_on(base, "acme/app", dotcom), None, "{base}");
        }
        let base = "https://ghe.example/api/v3";
        for url in [
            "https://user@ghe.example/acme/app/pull/42",
            "https://ghe.example/acme/app/pull/42?token=fixture",
            "https://ghe.example/acme/app/pull/42#files",
            "https://ghe.example/acme/other/pull/42",
            "https://ghe.example/acme/app/pull/0",
            "https://ghe.example/acme/app/issues/42",
            "https://ghe.example.invalid/acme/app/pull/42",
            "http://ghe.example/acme/app/pull/42",
        ] {
            assert_eq!(github_pull_url_on(base, "acme/app", url), None, "{url}");
        }
        // A base that is not a plain API URL confirms nothing.
        for bad in [
            "",
            "ghe.example",
            "https://user@ghe.example/api/v3",
            "ftp://ghe.example",
        ] {
            assert_eq!(github_pull_url_on(bad, "acme/app", ghe), None, "{bad}");
        }
        // The original function keeps confirming github.com only.
        assert_eq!(github_pull_url("acme/app", dotcom), Some(dotcom));
        assert_eq!(github_pull_url("acme/app", ghe), None);
    }

    #[test]
    fn oauth2_uses_the_wire_name_clients_send() {
        assert_eq!(
            serde_json::to_value(AuthMethod::OAuth2).unwrap(),
            serde_json::json!("oauth2")
        );
        for name in ["oauth2", "o_auth2"] {
            assert_eq!(
                serde_json::from_value::<AuthMethod>(serde_json::json!(name)).unwrap(),
                AuthMethod::OAuth2
            );
        }
        assert_eq!(
            serde_json::to_value(AuthMethod::ApiToken).unwrap(),
            serde_json::json!("api_token")
        );
    }

    #[test]
    fn x_posts_create_schema_requires_text_and_allows_replies() {
        let schema = x_posts_create_input_schema();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], serde_json::json!(["text"]));
        assert_eq!(schema["properties"]["text"]["maxLength"], 280);
        assert!(schema["properties"]["replyTo"].is_object());
        assert!(schema["properties"]["reply"]["properties"]["in_reply_to_tweet_id"].is_object());
    }
}
