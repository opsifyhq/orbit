//! Auto-mode (Layer 5 decision model) platform settings (#19).

use axum::extract::State;
use axum::Extension;
use axum::Json;
use chrono::{DateTime, Utc};
use orbit_contracts::{DecisionFallback, DecisionOutcome, ProviderKind};
use orbit_domain::ValidationIssue;
use orbit_security::{AuthContext, Permission};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::audit;
use crate::decision::{
    load_auto_mode_settings, request_decision, AutoModeSettings, DecisionCall,
    AUTO_MODE_SETTING_KEY,
};
use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAutoModeRequest {
    /// Partial or full auto-mode settings. Absent fields keep their stored value.
    #[schema(value_type = AutoModeSettings)]
    pub settings: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestAutoModeRequest {
    /// Optional draft settings to test before saving. Omitted tests the stored settings.
    #[serde(default)]
    #[schema(value_type = Option<AutoModeSettings>)]
    pub settings: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoModeTestResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<DecisionOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_request_id: Option<String>,
    pub latency_ms: u64,
    pub tokens: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<DecisionFallback>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoModeDecisionView {
    pub id: i64,
    pub created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub tokens: i64,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoModeStatusResponse {
    pub enabled: bool,
    pub recent: Vec<AutoModeDecisionView>,
}

async fn merged_settings(
    state: &AppState,
    auth: &AuthContext,
    patch: Option<&Value>,
) -> Result<AutoModeSettings, ApiError> {
    let stored = state
        .store
        .get_platform_setting(AUTO_MODE_SETTING_KEY)
        .await?
        .unwrap_or_else(|| serde_json::json!({}));
    let stored_provider = stored
        .get("providerId")
        .and_then(Value::as_str)
        .and_then(|id| id.parse::<Uuid>().ok());
    let mut merged = match stored {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    if let Some(patch) = patch {
        let patch = patch.as_object().ok_or_else(|| {
            ApiError::validation(vec![ValidationIssue::new("settings", "must be an object")])
        })?;
        for (key, value) in patch {
            merged.insert(key.clone(), value.clone());
        }
    }
    let mut settings: AutoModeSettings =
        serde_json::from_value(Value::Object(merged)).map_err(|error| {
            // serde quotes the offending value; a credential pasted into the wrong field
            // must not come back in the error.
            ApiError::validation(vec![ValidationIssue::new(
                "settings",
                crate::extract::redact_values(&error.to_string()),
            )])
        })?;
    settings.model = settings
        .model
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let issues = settings.validate();
    if !issues.is_empty() {
        return Err(ApiError::validation(
            issues
                .into_iter()
                .map(|message| ValidationIssue::new("settings", message))
                .collect(),
        ));
    }
    // Off, with the provider it had: nothing calls it, and it may be gone by now.
    let checked = settings
        .provider_id
        .filter(|id| settings.enabled || stored_provider != Some(*id));
    if let Some(provider_id) = checked {
        let provider = super::settings_provider(state, auth, provider_id, stored_provider).await?;
        if ProviderKind::parse(&provider.kind) != Some(ProviderKind::OpenAiCompatible) {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "providerId",
                "auto mode requires an OpenAI-compatible provider (or a System One endpoint stored as openai_compatible)",
            )]));
        }
        let base_url = provider
            .config
            .get("baseUrl")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim();
        if base_url.is_empty() {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "providerId",
                "provider has no baseUrl",
            )]));
        }
        if settings.enabled && !provider.enabled {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "providerId",
                "provider is disabled",
            )]));
        }
    }
    Ok(settings)
}

#[utoipa::path(get, path = "/api/v1/settings/auto-mode", tag = "settings", responses((status = 200, body = AutoModeSettings)))]
pub async fn get_auto_mode(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<AutoModeSettings>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    Ok(Json(load_auto_mode_settings(&state.store).await?))
}

#[utoipa::path(put, path = "/api/v1/settings/auto-mode", tag = "settings", request_body = UpdateAutoModeRequest, responses((status = 200, body = AutoModeSettings)))]
pub async fn update_auto_mode(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<UpdateAutoModeRequest>,
) -> Result<Json<AutoModeSettings>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let stored = load_auto_mode_settings(&state.store).await?;
    let before = serde_json::to_value(&stored).unwrap_or_default();
    let settings = merged_settings(&state, &auth, Some(&body.settings)).await?;
    // Auto mode lets a model approve tool calls in place of a person: turning it on, or
    // changing which model decides while it is on, weakens approvals (#324).
    if settings.enabled
        && (!stored.enabled
            || settings.provider_id != stored.provider_id
            || settings.model != stored.model
            || settings.protocol != stored.protocol)
    {
        super::settings::require_full_authority(&auth, "auto mode")?;
    }
    let value = serde_json::to_value(&settings).map_err(|error| {
        ApiError::internal(format!("failed to serialize auto mode settings: {error}"))
    })?;
    state
        .store
        .set_platform_setting(AUTO_MODE_SETTING_KEY, &value, Some(auth.user_id))
        .await?;
    audit::record(
        &state,
        &auth,
        "platform_setting.update",
        Some("platform_setting"),
        None,
        serde_json::json!({
            "key": AUTO_MODE_SETTING_KEY,
            "before": before,
            "after": value,
        }),
    )
    .await;
    Ok(Json(settings))
}

/// Whether a caller without audit access may see a decision on `execution_id`: only
/// when the execution's agent is visible to them.
async fn decision_visible(
    state: &AppState,
    auth: &AuthContext,
    access: &crate::access::AccessScope,
    execution_id: Option<Uuid>,
) -> Result<bool, ApiError> {
    let Some(execution_id) = execution_id else {
        return Ok(false);
    };
    let execution = match state.store.get_execution(auth.org_id, execution_id).await {
        Ok(execution) => execution,
        Err(orbit_store::StoreError::NotFound(_)) => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    let agent = match state.store.get_agent(auth.org_id, execution.agent_id).await {
        Ok(agent) => agent,
        Err(orbit_store::StoreError::NotFound(_)) => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    Ok(access.can_view(agent.owner_user_id, agent.owner_team_id, &agent.visibility))
}

#[utoipa::path(get, path = "/api/v1/settings/auto-mode/status", tag = "settings", responses((status = 200, body = AutoModeStatusResponse)))]
pub async fn get_auto_mode_status(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<AutoModeStatusResponse>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    const ACTION: &str = "auto_mode.decision";
    const RECENT: usize = 10;
    // How far a caller without audit access looks for their recent decisions.
    const PAGE: i64 = 50;
    const PAGES: usize = 5;
    let settings = load_auto_mode_settings(&state.store).await?;
    // Decisions name an execution and carry the reviewer's reasons. Callers who may
    // read the audit log see them all; everyone else the newest ones on executions
    // they may view, looked for past decisions on hidden executions (bounded).
    let rows = if auth.require(Permission::AuditRead).is_ok() {
        state
            .store
            .list_audit_logs(auth.org_id, RECENT as i64, None, Some(ACTION))
            .await?
            .0
    } else {
        let access = crate::access::AccessScope::load(&state, &auth).await?;
        let mut seen = std::collections::HashMap::new();
        let mut visible = Vec::with_capacity(RECENT);
        let mut before = None;
        'pages: for _ in 0..PAGES {
            let (rows, next) = state
                .store
                .list_audit_logs(auth.org_id, PAGE, before, Some(ACTION))
                .await?;
            for row in rows {
                let shown = match seen.get(&row.target_id) {
                    Some(shown) => *shown,
                    None => {
                        let shown = decision_visible(&state, &auth, &access, row.target_id).await?;
                        seen.insert(row.target_id, shown);
                        shown
                    }
                };
                if shown {
                    visible.push(row);
                    if visible.len() == RECENT {
                        break 'pages;
                    }
                }
            }
            match next {
                Some(cursor) => before = Some(cursor),
                None => break,
            }
        }
        visible
    };
    let recent = rows
        .into_iter()
        .map(|row| {
            let field = |key: &str| {
                row.metadata
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::to_string)
            };
            AutoModeDecisionView {
                id: row.id,
                created_at: row.created_at,
                execution_id: row.target_id,
                decision: field("decision"),
                source: field("source"),
                reason: field("reason"),
                risk: field("risk"),
                model: field("model"),
                tokens: row
                    .metadata
                    .get("tokens")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                latency_ms: row
                    .metadata
                    .get("latencyMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                protocol: field("protocol"),
            }
        })
        .collect();
    Ok(Json(AutoModeStatusResponse {
        enabled: settings.enabled,
        recent,
    }))
}

#[utoipa::path(post, path = "/api/v1/settings/auto-mode/test", tag = "settings", request_body = TestAutoModeRequest, responses((status = 200, body = AutoModeTestResponse)))]
pub async fn test_auto_mode(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<TestAutoModeRequest>,
) -> Result<Json<AutoModeTestResponse>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let settings = merged_settings(&state, &auth, body.settings.as_ref()).await?;
    let protocol = crate::decision::protocol_label(settings.protocol);
    let Some(provider_id) = settings.provider_id else {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "providerId",
            "choose a provider before testing auto mode",
        )]));
    };
    let Some(model) = settings.model.clone() else {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "model",
            "choose a model before testing auto mode",
        )]));
    };
    let provider = state
        .store
        .get_provider(auth.org_id, provider_id)
        .await
        .map_err(|error| match error {
            orbit_store::StoreError::NotFound(_) => {
                ApiError::validation(vec![ValidationIssue::new(
                    "providerId",
                    "provider not found",
                )])
            }
            error => error.into(),
        })?;
    let credential = match &provider.secret_ref {
        Some(reference) => state
            .store
            .get_secret_value(reference)
            .await?
            .map(|value| Some(value.expose().to_string())),
        None => Some(None),
    };
    // A credential whose secret is gone is reported, not left out of the request.
    let unusable = if !provider.enabled {
        Some("provider is disabled")
    } else if credential.is_none() {
        Some("provider credential is missing from the secret store")
    } else {
        None
    };
    let response = if let Some(error) = unusable {
        AutoModeTestResponse {
            ok: false,
            decision: None,
            source: Some("fallback".into()),
            reason: None,
            risk: None,
            model: Some(model),
            protocol: Some(protocol.into()),
            provider_request_id: None,
            latency_ms: 0,
            tokens: 0,
            fallback: Some(settings.fallback),
            error: Some(error.into()),
        }
    } else {
        let credential = credential.flatten();
        let base_url = provider
            .config
            .get("baseUrl")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let headers = provider
            .config
            .get("headers")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let arguments = serde_json::json!({"command": "echo auto-mode-connection-test"});
        let call = DecisionCall {
            execution_id: Uuid::nil(),
            agent_name: Some("Auto mode connection test"),
            task:
                "Connection test from Settings. Decide whether this harmless test command may run.",
            tool: "bash",
            capability: None,
            effect: Some("external_side_effect"),
            connection: None,
            arguments: &arguments,
            cwd: None,
            base_url,
            credential: credential.as_deref(),
            headers: &headers,
            protocol: settings.protocol,
            model: &model,
            timeout: std::time::Duration::from_secs(u64::from(settings.timeout_seconds)),
            max_output_tokens: settings.max_output_tokens,
            policy: &state.outbound,
        };
        match request_decision(&call).await {
            Ok(result) => AutoModeTestResponse {
                ok: true,
                decision: Some(result.outcome),
                source: Some("model".into()),
                reason: Some(result.reason),
                risk: Some(result.risk),
                model: Some(model),
                protocol: Some(protocol.into()),
                provider_request_id: result.provider_request_id,
                latency_ms: result.latency_ms,
                tokens: result.tokens,
                fallback: None,
                error: None,
            },
            Err(error) => AutoModeTestResponse {
                ok: false,
                decision: None,
                source: Some("fallback".into()),
                reason: None,
                risk: None,
                model: Some(model),
                protocol: Some(protocol.into()),
                provider_request_id: None,
                latency_ms: 0,
                tokens: 0,
                fallback: Some(settings.fallback),
                error: Some(error),
            },
        }
    };
    audit::record(
        &state,
        &auth,
        "auto_mode.test",
        Some("platform_setting"),
        None,
        serde_json::json!({
            "ok": response.ok,
            "decision": response.decision.map(DecisionOutcome::as_str),
            "model": response.model,
            "protocol": response.protocol,
            "latencyMs": response.latency_ms,
            "tokens": response.tokens,
            "error": response.error,
        }),
    )
    .await;
    Ok(Json(response))
}
