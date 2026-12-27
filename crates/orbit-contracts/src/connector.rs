use serde::{Deserialize, Serialize};

use orbit_domain::CapabilityEffect;

/// Tool event messages paired by writeId. Persist the start before network I/O.
/// Missing confirmation requires inspection, even after a worker restart.
pub const GITHUB_WRITE_START: &str = "GitHub write started; verify remote state if unconfirmed";
pub const GITHUB_WRITE_OK: &str = "GitHub write confirmed";

/// What is known about a connector call that failed. A failed `tool_call` event carries it
/// as [`CALL_OUTCOME`]; an event without it is from an older worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CallOutcome {
    /// Nothing changed: it was refused before it was sent, or answered with a 4xx.
    /// Every failed read is this.
    NotApplied,
    /// A write that was sent and got no usable answer (a timeout, a dropped connection,
    /// a 5xx, an answer that does not confirm it). It may have been applied.
    Unknown,
}

impl CallOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotApplied => "not_applied",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::NotApplied, Self::Unknown]
            .into_iter()
            .find(|outcome| outcome.as_str() == value)
    }
}

/// Fields of a connector call's `tool_call` event. `callOutcome` is on failed calls only
/// and not named `outcome`, which other events use for a step's own label.
pub const CALL_OUTCOME: &str = "callOutcome";
/// Hash of the tool and its whole arguments, on failed and executed calls: a later call
/// with the same hash is the same call tried again.
pub const CALL_HASH: &str = "callHash";
/// `true` on the event of a call that ended because its approval was not given. The
/// approval itself says what happened to it.
pub const APPROVAL_REFUSED: &str = "approvalRefused";
/// `true` on the event of a call whose service refused the connection's credential. The API
/// then marks the connection's last check as failed.
pub const CREDENTIAL_REFUSED: &str = "credentialRefused";

/// What a call was aimed at, from its arguments: "acme/app #42", "reports/2026/q1.csv" or
/// "production/web". `None` when the arguments name no place.
pub fn call_target(arguments: &serde_json::Value) -> Option<String> {
    let text = |key: &str| match &arguments[key] {
        serde_json::Value::String(value) => Some(value.trim().to_string()),
        serde_json::Value::Number(value) => Some(value.to_string()),
        _ => None,
    };
    let place = [
        &["owner", "repo"][..],
        &["project"],
        &["repository"],
        &["bucket", "key"],
        &["namespace", "name"],
    ]
    .into_iter()
    .find_map(|keys| {
        let parts: Vec<String> = keys.iter().filter_map(|key| text(key)).collect();
        (!parts.concat().is_empty()).then(|| parts.join("/"))
    })?;
    Some(match text("number").or_else(|| text("iid")) {
        Some(number) => format!("{place} #{number}"),
        None => place,
    })
}

/// Why a connector call failed. A plain message converts to
/// [`CallOutcome::NotApplied`], so `?` on a message is right only before a write is sent;
/// after that use one of the constructors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallError {
    pub message: String,
    pub outcome: CallOutcome,
    /// The service refused the connection's credential.
    pub credential_refused: bool,
}

impl CallError {
    /// A write that was sent and is not confirmed.
    pub fn unknown(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            outcome: CallOutcome::Unknown,
            credential_refused: false,
        }
    }

    /// The service answered with this HTTP status. Only a 4xx says nothing was changed.
    pub fn answered(status: u16, message: impl Into<String>) -> Self {
        if (400..500).contains(&status) {
            Self {
                credential_refused: status == 401,
                ..message.into().into()
            }
        } else {
            Self::unknown(message)
        }
    }

    /// No answer. `never_sent` when the request did not leave, for example because no
    /// connection could be made.
    pub fn unanswered(never_sent: bool, message: impl Into<String>) -> Self {
        if never_sent {
            message.into().into()
        } else {
            Self::unknown(message)
        }
    }
}

impl From<String> for CallError {
    fn from(message: String) -> Self {
        Self {
            message,
            outcome: CallOutcome::NotApplied,
            credential_refused: false,
        }
    }
}

impl From<&str> for CallError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CallError {}

/// A pulls.create receipt may carry the exact URL returned by GitHub. Never
/// forward arbitrary response text, credentials, query strings or foreign links.
///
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
    fn only_a_4xx_or_an_unsent_call_is_proof_that_nothing_changed() {
        for (error, outcome) in [
            (CallError::from("refused here"), CallOutcome::NotApplied),
            (CallError::answered(403, "x"), CallOutcome::NotApplied),
            (CallError::answered(404, "x"), CallOutcome::NotApplied),
            // Accepted, but the answer could not be used.
            (CallError::answered(201, "x"), CallOutcome::Unknown),
            (CallError::answered(500, "x"), CallOutcome::Unknown),
            (CallError::answered(503, "x"), CallOutcome::Unknown),
            (CallError::unanswered(true, "x"), CallOutcome::NotApplied),
            (CallError::unanswered(false, "x"), CallOutcome::Unknown),
        ] {
            assert_eq!(error.outcome, outcome, "{error:?}");
            // What events store is what readers of events parse.
            assert_eq!(serde_json::json!(outcome), outcome.as_str());
            assert_eq!(CallOutcome::parse(outcome.as_str()), Some(outcome));
        }
        assert_eq!(CallOutcome::parse("done"), None);
        // Only a 401 is about the credential: a 403 is about what it may do.
        assert!(CallError::answered(401, "x").credential_refused);
        assert!(!CallError::answered(403, "x").credential_refused);
    }

    #[test]
    fn a_call_names_the_place_it_was_aimed_at() {
        for (arguments, target) in [
            (
                serde_json::json!({ "owner": "acme", "repo": "app", "number": 42 }),
                Some("acme/app #42"),
            ),
            (
                serde_json::json!({ "owner": "acme", "repo": "app" }),
                Some("acme/app"),
            ),
            (
                serde_json::json!({ "project": "acme/web", "iid": 7 }),
                Some("acme/web #7"),
            ),
            (
                serde_json::json!({ "repository": "acme/app", "branch": "x" }),
                Some("acme/app"),
            ),
            (
                serde_json::json!({ "bucket": "reports", "key": "q1.csv" }),
                Some("reports/q1.csv"),
            ),
            (
                serde_json::json!({ "namespace": "production", "name": "web" }),
                Some("production/web"),
            ),
            (serde_json::json!({ "text": "hello", "number": 3 }), None),
            (serde_json::json!({ "project": " " }), None),
            (serde_json::json!("not an object"), None),
        ] {
            assert_eq!(call_target(&arguments).as_deref(), target, "{arguments}");
        }
    }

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
        // The limit is weighted: a URL of any length counts as 23.
        assert!(schema["properties"]["text"].get("maxLength").is_none());
        assert!(schema["properties"]["replyTo"].is_object());
        assert!(schema["properties"]["reply"]["properties"]["in_reply_to_tweet_id"].is_object());
    }
}
