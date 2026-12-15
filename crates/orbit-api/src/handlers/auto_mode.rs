//! Auto-mode (Layer 5 decision model) platform settings (#19).

use axum::extract::State;
use axum::Extension;
use axum::Json;
use orbit_contracts::ProviderKind;
use orbit_domain::ValidationIssue;
use orbit_security::{AuthContext, Permission};
use serde::Deserialize;

use crate::audit;
use crate::decision::{load_auto_mode_settings, AutoModeSettings, AUTO_MODE_SETTING_KEY};
use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAutoModeRequest {
    /// Partial or full auto-mode settings. Absent fields keep their stored value.
    #[schema(value_type = AutoModeSettings)]
    pub settings: serde_json::Value,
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
    let stored = state
        .store
        .get_platform_setting(AUTO_MODE_SETTING_KEY)
        .await?
        .unwrap_or_else(|| serde_json::json!({}));
    let mut merged = match stored {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let patch = body.settings.as_object().ok_or_else(|| {
        ApiError::validation(vec![ValidationIssue::new("settings", "must be an object")])
    })?;
    for (key, value) in patch {
        merged.insert(key.clone(), value.clone());
    }
    let mut settings: AutoModeSettings = serde_json::from_value(serde_json::Value::Object(merged))
        .map_err(|error| {
            ApiError::validation(vec![ValidationIssue::new("settings", error.to_string())])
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
    if let Some(provider_id) = settings.provider_id {
        let provider = state
            .store
            .get_provider(auth.org_id, provider_id)
            .await
            .map_err(|_| {
                ApiError::validation(vec![ValidationIssue::new(
                    "providerId",
                    "provider not found",
                )])
            })?;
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
    let before =
        serde_json::to_value(load_auto_mode_settings(&state.store).await?).unwrap_or_default();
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
