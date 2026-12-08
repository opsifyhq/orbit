use serde_json::Value;
use uuid::Uuid;

use orbit_security::{AuthContext, AuthMethod};

use crate::state::AppState;

/// Best-effort audit write. Never fails a user request, but logs loudly.
pub async fn record(
    state: &AppState,
    auth: &AuthContext,
    action: &str,
    target_type: Option<&str>,
    target_id: Option<Uuid>,
    metadata: Value,
) {
    let actor_type = match auth.method {
        AuthMethod::ApiToken => "api_token",
        AuthMethod::Anonymous | AuthMethod::Dev | AuthMethod::Oidc => "user",
    };
    let metadata = with_attribution(metadata, auth.token_id, crate::request_id::current_client());
    let result = state
        .store
        .append_audit_log(
            auth.org_id,
            actor_type,
            Some(auth.user_id),
            Some(&auth.email),
            action,
            target_type,
            target_id,
            metadata,
            Some(&crate::request_id::current()),
            None,
        )
        .await;
    if let Err(err) = result {
        tracing::error!(error = %err, action, "failed to write audit log");
    }
}

/// Adds the API token that made the request and the client the caller reported, so an
/// entry made through `orbit-mcp` or another integration can be told apart from the web
/// app. Keys a handler already set win.
fn with_attribution(metadata: Value, token_id: Option<Uuid>, client: Option<String>) -> Value {
    let mut metadata = match metadata {
        Value::Object(map) => map,
        Value::Null => serde_json::Map::new(),
        other => {
            let mut map = serde_json::Map::new();
            map.insert("value".into(), other);
            map
        }
    };
    if let Some(token_id) = token_id {
        metadata
            .entry("tokenId")
            .or_insert_with(|| Value::String(token_id.to_string()));
    }
    if let Some(client) = client {
        metadata.entry("client").or_insert(Value::String(client));
    }
    Value::Object(metadata)
}

#[cfg(test)]
mod tests {
    use super::with_attribution;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn attribution_adds_token_and_client_without_overwriting() {
        let token = Uuid::nil();
        let value = with_attribution(
            json!({ "agentId": "a", "client": "kept" }),
            Some(token),
            Some("orbit-mcp/1".into()),
        );
        assert_eq!(value["agentId"], "a");
        assert_eq!(value["client"], "kept");
        assert_eq!(value["tokenId"], token.to_string());
        let value = with_attribution(json!(null), None, Some("orbit-mcp/1".into()));
        assert_eq!(value, json!({ "client": "orbit-mcp/1" }));
    }
}
