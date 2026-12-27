//! Platform settings (OIDC, etc.) manageable from the UI.

use axum::extract::State;
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};

use orbit_security::{AuthContext, Permission};

use orbit_domain::ValidationIssue;

use crate::audit;
use crate::error::ApiError;
use crate::extract::ApiJson;
use crate::state::AppState;

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OidcSettings {
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub redirect_uri: String,
    #[serde(default)]
    pub scopes: String,
    #[serde(default)]
    pub audience: String,
    #[serde(default)]
    pub jwks_url: String,
    #[serde(default)]
    pub auto_provision: bool,
    #[serde(default)]
    pub default_role: String,
    /// Claim carrying IdP groups/roles (default `groups`).
    #[serde(default)]
    pub role_claim: String,
    /// Claim used as the unique OIDC identity/email (default `email`).
    #[serde(default)]
    pub email_claim: String,
    /// IdP group/claim value -> ORBIT role name.
    #[serde(default)]
    pub group_roles: std::collections::BTreeMap<String, String>,
    /// IdP group -> `team-slug:role` (access team membership).
    #[serde(default)]
    pub team_groups: std::collections::BTreeMap<String, String>,
    /// Create missing access teams for mapped groups.
    #[serde(default)]
    pub auto_create_teams: bool,
    /// Deny users whose groups match no role/team mapping.
    #[serde(default)]
    pub require_mapped_group: bool,
    /// Re-evaluate the stored role on every login when a mapping matches.
    #[serde(default)]
    pub sync_roles: bool,
    /// Link an incoming identity to an existing user by email only when the token says
    /// `email_verified: true` (a missing claim also blocks linking). This setting can
    /// only turn the requirement on: it is already on unless
    /// `ORBIT_OIDC_REQUIRE_VERIFIED_EMAIL=false` turned it off (the default is on).
    #[serde(default)]
    pub require_verified_email: bool,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOidcRequest {
    /// Partial or full OIDC settings. Fields that are absent keep their stored value.
    /// Kept as raw JSON so "absent" can be told apart from "empty"; the schema is
    /// still `OidcSettings`.
    #[schema(value_type = OidcSettings)]
    pub settings: serde_json::Value,
}

/// Settings whose empty value means either "cleared" or "never sent": releases up to 0.45.0
/// stored one for every field that a first save left out.
const OIDC_CLEARABLE: [&str; 3] = ["groupRoles", "teamGroups", "syncRoles"];
/// Where the stored row, and only that, records which of [`OIDC_CLEARABLE`] were sent.
const OIDC_SENT_KEY: &str = "sentFields";

/// Whether somebody sent `field`, so that an empty value in this stored row is their choice.
fn oidc_sent(row: &serde_json::Value, field: &str) -> bool {
    row[OIDC_SENT_KEY]
        .as_array()
        .is_some_and(|sent| sent.iter().any(|name| name == field))
}

/// Overlay the keys present in `patch` onto the stored settings object and parse the
/// result. Absent keys keep their stored value or, when nothing is stored yet, the
/// defaults `GET /api/v1/settings/oidc` shows ([`oidc_defaults`] of `env`). A stored row
/// that is not in effect ([`follows_environment`]) counts as nothing stored: its values
/// were not shown, so a save must not bring them into effect (#1022). Errors describe
/// the first malformed field.
fn merge_oidc_settings(
    stored: Option<serde_json::Value>,
    patch: serde_json::Value,
    env: Option<&orbit_security::OidcConfig>,
) -> Result<OidcSettings, ValidationIssue> {
    let serde_json::Value::Object(patch) = patch else {
        return Err(ValidationIssue::new("settings", "must be an object"));
    };
    let mut merged = match stored {
        Some(serde_json::Value::Object(map)) if !follows_environment(map.get("issuer"), env) => map,
        shown => match serde_json::to_value(oidc_settings_or_defaults(shown, env)) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        },
    };
    for (key, value) in patch {
        merged.insert(key, value);
    }
    serde_json::from_value(serde_json::Value::Object(merged)).map_err(|e| {
        ValidationIssue::new("settings", crate::extract::redact_values(&e.to_string()))
    })
}

#[utoipa::path(get, path = "/api/v1/settings/oidc", tag = "settings", responses((status = 200, body = OidcSettings)))]
pub async fn get_oidc(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<OidcSettings>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let stored = state.store.get_platform_setting("oidc").await?;
    Ok(Json(oidc_settings_or_defaults(
        stored,
        state.auth.oidc.as_ref(),
    )))
}

/// The stored OIDC settings, or the defaults ([`oidc_defaults`] of `env`) when nothing
/// is stored or the stored value does not parse. Every field has a serde default, so
/// parsing `{}` in place of "nothing stored" gave empty scopes and claims and
/// `autoProvision: false`, not these defaults. An empty mapping that nobody sent shows the
/// one of the environment, which is in effect ([`merge_stored_oidc`]). So does every
/// value of a row without an issuer, of which sign-in uses next to nothing (#1022).
fn oidc_settings_or_defaults(
    stored: Option<serde_json::Value>,
    env: Option<&orbit_security::OidcConfig>,
) -> OidcSettings {
    let defaults = oidc_defaults(env);
    let Some(row) = stored else {
        return defaults;
    };
    let Ok(mut settings) = serde_json::from_value::<OidcSettings>(row.clone()) else {
        return defaults;
    };
    if follows_environment(row.get("issuer"), env) {
        return oidc_defaults(stored_over_environment(env.cloned(), row).as_ref());
    }
    if settings.group_roles.is_empty() && !oidc_sent(&row, "groupRoles") {
        settings.group_roles = defaults.group_roles;
    }
    if settings.team_groups.is_empty() && !oidc_sent(&row, "teamGroups") {
        settings.team_groups = defaults.team_groups;
    }
    if !oidc_sent(&row, "syncRoles") {
        settings.sync_roles |= defaults.sync_roles;
    }
    settings
}

/// Whether sign-in follows the environment in spite of a stored row: the row has no
/// issuer, and the environment configures sign-in. Without either there is no sign-in
/// to follow, and the row is what somebody is still filling in.
fn follows_environment(
    issuer: Option<&serde_json::Value>,
    env: Option<&orbit_security::OidcConfig>,
) -> bool {
    env.is_some()
        && issuer
            .and_then(serde_json::Value::as_str)
            .is_none_or(|issuer| issuer.trim().is_empty())
}

/// The OIDC settings in effect when nothing is stored: the configuration from the
/// environment (`ORBIT_OIDC_*`) when there is one, otherwise the built-in defaults. A
/// first save merges onto these, so saving some fields does not turn, for example,
/// `ORBIT_OIDC_AUTO_PROVISION=false` back on, and changing a trust field from its
/// environment value needs full authority.
fn oidc_defaults(env: Option<&orbit_security::OidcConfig>) -> OidcSettings {
    match env {
        Some(env) => OidcSettings {
            issuer: env.issuer.clone(),
            client_id: env.client_id.clone(),
            redirect_uri: env.redirect_uri.clone(),
            scopes: env.scopes.join(" "),
            audience: env.audience.clone(),
            jwks_url: env.jwks_url.clone(),
            auto_provision: env.auto_provision,
            default_role: env.default_role.as_str().into(),
            role_claim: env.role_claim.clone(),
            email_claim: env.email_claim.clone(),
            group_roles: env
                .group_roles
                .iter()
                .map(|(group, role)| (group.clone(), role.as_str().into()))
                .collect(),
            team_groups: env
                .team_groups
                .iter()
                .map(|(group, team, role)| (group.clone(), format!("{team}:{role}")))
                .collect(),
            auto_create_teams: env.auto_create_teams,
            require_mapped_group: env.require_mapped_group,
            sync_roles: env.sync_roles,
            require_verified_email: env.require_verified_email,
        },
        None => OidcSettings {
            issuer: String::new(),
            client_id: String::new(),
            redirect_uri: String::new(),
            scopes: "openid profile email".into(),
            audience: String::new(),
            jwks_url: String::new(),
            auto_provision: true,
            default_role: "viewer".into(),
            role_claim: "groups".into(),
            email_claim: "email".into(),
            group_roles: Default::default(),
            team_groups: Default::default(),
            auto_create_teams: false,
            require_mapped_group: false,
            sync_roles: false,
            require_verified_email: orbit_security::DEFAULT_REQUIRE_VERIFIED_EMAIL,
        },
    }
}

/// Validate OIDC settings. Returns field-level issues; `None`-free means valid.
fn validate_oidc(state: &AppState, settings: &OidcSettings) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    for (path, value) in [
        ("settings.issuer", &settings.issuer),
        ("settings.jwksUrl", &settings.jwks_url),
    ] {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match reqwest::Url::parse(value) {
            Ok(url) if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() => {
                issues.push(ValidationIssue::new(path, "must be an http(s) URL"));
            }
            Ok(url) if url.scheme() != "https" && state.is_production() => {
                issues.push(ValidationIssue::new(
                    path,
                    "must use https when ORBIT_ENV=production",
                ));
            }
            Ok(_) => {}
            Err(_) => issues.push(ValidationIssue::new(path, "must be a valid URL")),
        }
    }
    let redirect = settings.redirect_uri.trim();
    if !redirect.is_empty() && reqwest::Url::parse(redirect).is_err() {
        issues.push(ValidationIssue::new(
            "settings.redirectUri",
            "must be a valid URL",
        ));
    }

    let mut role_refs: Vec<(String, &str)> = Vec::new();
    if !settings.default_role.trim().is_empty() {
        role_refs.push(("settings.defaultRole".into(), settings.default_role.trim()));
    }
    for (group, role) in &settings.group_roles {
        role_refs.push((format!("settings.groupRoles.{group}"), role.trim()));
    }
    // Only built-in roles take effect at OIDC login (`apply_stored_oidc` parses them as
    // `UserRole`), so accepting a custom role name here would be saved and then ignored.
    for (path, role) in role_refs {
        if role.parse::<orbit_domain::UserRole>().is_err() {
            issues.push(ValidationIssue::new(
                path,
                format!(
                    "unknown role '{role}': OIDC mappings support the built-in roles \
                     (owner, admin, operator, viewer)"
                ),
            ));
        }
    }
    for (group, value) in &settings.team_groups {
        let valid = value.split_once(':').is_some_and(|(team, role)| {
            !team.trim().is_empty() && matches!(role.trim(), "lead" | "member" | "viewer")
        });
        if !valid {
            issues.push(ValidationIssue::new(
                format!("settings.teamGroups.{group}"),
                "must be '<team-slug>:<lead|member|viewer>'",
            ));
        }
    }
    issues
}

/// Audit-safe summary of OIDC settings. The settings hold no client secret; only
/// non-sensitive configuration is summarised (mappings by count, not content).
fn oidc_audit_summary(settings: &OidcSettings) -> serde_json::Value {
    serde_json::json!({
        "issuer": settings.issuer,
        "clientId": settings.client_id,
        "redirectUri": settings.redirect_uri,
        "scopes": settings.scopes,
        "jwksUrl": settings.jwks_url,
        "audience": settings.audience,
        "autoProvision": settings.auto_provision,
        "defaultRole": settings.default_role,
        "roleClaim": settings.role_claim,
        "emailClaim": settings.email_claim,
        "groupRoles": settings.group_roles.len(),
        "teamGroups": settings.team_groups.len(),
        "autoCreateTeams": settings.auto_create_teams,
        "requireMappedGroup": settings.require_mapped_group,
        "syncRoles": settings.sync_roles,
        "requireVerifiedEmail": settings.require_verified_email,
    })
}

/// Update the OIDC sign-in settings.
///
/// This is a merge: only the fields present in `settings` change, and absent fields
/// (including `roleClaim`, `groupRoles`, `teamGroups`, `autoCreateTeams`,
/// `requireMappedGroup` and `syncRoles`) are preserved. To clear a mapping, send it
/// explicitly (for example `"groupRoles": {}`). The merged result is validated before
/// it is stored.
#[utoipa::path(put, path = "/api/v1/settings/oidc", tag = "settings", request_body = UpdateOidcRequest, responses((status = 200, body = OidcSettings), (status = 422, body = crate::error::ErrorEnvelope)))]
pub async fn update_oidc(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiJson(body): ApiJson<UpdateOidcRequest>,
) -> Result<Json<OidcSettings>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let stored_before = state.store.get_platform_setting("oidc").await?;
    let env = state.auth.oidc.as_ref();
    let previous = stored_before
        .clone()
        .map(|row| oidc_settings_or_defaults(Some(row), env));
    let before = previous.as_ref().map(oidc_audit_summary);
    let sent: Vec<&str> = OIDC_CLEARABLE
        .into_iter()
        .filter(|field| {
            body.settings.get(field).is_some()
                || stored_before
                    .as_ref()
                    .is_some_and(|row| oidc_sent(row, field))
        })
        .collect();
    let merged = merge_oidc_settings(stored_before, body.settings, env)
        .map_err(|issue| ApiError::validation(vec![issue]))?;
    let issues = validate_oidc(&state, &merged);
    if !issues.is_empty() {
        return Err(ApiError::validation(issues));
    }
    let mut value =
        serde_json::to_value(&merged).map_err(|e| ApiError::bad_request(e.to_string()))?;
    value[OIDC_SENT_KEY] = serde_json::json!(sent);
    // Compared as they take effect: clearing a mapping of the environment is a change.
    let next = oidc_settings_or_defaults(Some(value.clone()), env);
    let trust_changes = changed_oidc_trust_fields(previous.as_ref(), &next, env);
    if !trust_changes.is_empty() {
        require_full_authority(
            &auth,
            &format!(
                "the OIDC sign-in trust settings ({})",
                trust_changes.join(", ")
            ),
        )?;
    }
    // Nothing stored counts as the settings in effect, as for the trust fields: a role
    // the environment already maps sign-ins to is not a change.
    let baseline = previous.clone().unwrap_or_else(|| oidc_defaults(env));
    require_oidc_role_ceiling(&auth, Some(&baseline), &next)?;
    let stored = state
        .store
        .set_platform_setting("oidc", &value, Some(auth.user_id))
        .await?;
    let settings = oidc_settings_or_defaults(Some(stored), env);
    audit::record(
        &state,
        &auth,
        "settings.oidc.update",
        Some("platform_setting"),
        None,
        serde_json::json!({ "before": before, "after": oidc_audit_summary(&settings) }),
    )
    .await;
    Ok(Json(settings))
}

/// Fields that decide whom ORBIT trusts for sign-in and how identities are linked and
/// provisioned (#387). Changing any of them needs full authority, like the other
/// installation-wide security switches: a new issuer locks out every existing user and
/// lets the new identity provider link never-signed-in accounts (Owners included) by
/// email, and team mappings can grant access-team roles the role ceiling does not cover.
/// Returns the API names of the fields that change; nothing stored yet counts as the
/// defaults a first save merges onto ([`oidc_defaults`] of `env`).
fn changed_oidc_trust_fields(
    previous: Option<&OidcSettings>,
    next: &OidcSettings,
    env: Option<&orbit_security::OidcConfig>,
) -> Vec<&'static str> {
    let defaults;
    let previous = match previous {
        Some(previous) => previous,
        None => {
            defaults = oidc_defaults(env);
            &defaults
        }
    };
    let text = |a: &str, b: &str| a.trim() != b.trim();
    let mut changed = Vec::new();
    for (name, differs) in [
        ("issuer", text(&previous.issuer, &next.issuer)),
        ("jwksUrl", text(&previous.jwks_url, &next.jwks_url)),
        ("audience", text(&previous.audience, &next.audience)),
        ("clientId", text(&previous.client_id, &next.client_id)),
        (
            "redirectUri",
            text(&previous.redirect_uri, &next.redirect_uri),
        ),
        ("emailClaim", text(&previous.email_claim, &next.email_claim)),
        ("roleClaim", text(&previous.role_claim, &next.role_claim)),
        (
            "autoProvision",
            previous.auto_provision != next.auto_provision,
        ),
        ("syncRoles", previous.sync_roles != next.sync_roles),
        (
            "requireVerifiedEmail",
            previous.require_verified_email != next.require_verified_email,
        ),
        (
            "requireMappedGroup",
            previous.require_mapped_group != next.require_mapped_group,
        ),
        ("teamGroups", previous.team_groups != next.team_groups),
        (
            "autoCreateTeams",
            previous.auto_create_teams != next.auto_create_teams,
        ),
    ] {
        if differs {
            changed.push(name);
        }
    }
    changed
}

/// Grant ceiling for OIDC role mappings (#324). A user with `settings:write` must not be
/// able to give sign-ins a role with permissions they do not hold themselves, for example
/// by mapping their own IdP group to `owner`. Only mappings that change are checked, so
/// editing other fields keeps working when an Owner configured higher roles earlier.
fn require_oidc_role_ceiling(
    auth: &AuthContext,
    previous: Option<&OidcSettings>,
    next: &OidcSettings,
) -> Result<(), ApiError> {
    let mut changed: Vec<&str> = Vec::new();
    let default_role = next.default_role.trim();
    if !default_role.is_empty()
        && previous.is_none_or(|previous| previous.default_role.trim() != default_role)
    {
        changed.push(default_role);
    }
    for (group, role) in &next.group_roles {
        let unchanged = previous
            .and_then(|previous| previous.group_roles.get(group))
            .is_some_and(|before| before.trim() == role.trim());
        if !unchanged {
            changed.push(role.trim());
        }
    }
    let held = auth.permissions();
    for role in changed {
        let Ok(role) = role.parse::<orbit_domain::UserRole>() else {
            continue; // validate_oidc reported it
        };
        let granted: Vec<String> = Permission::all_for(role)
            .into_iter()
            .map(str::to_string)
            .collect();
        if !orbit_security::ungranted_permissions(&held, &granted).is_empty() {
            return Err(ApiError::forbidden(format!(
                "you cannot map sign-ins to the {} role, which has permissions you do not hold",
                role.as_str()
            )));
        }
    }
    Ok(())
}

/// Organization-wide switches that weaken isolation or approval controls need every
/// permission (an Owner, or a custom role that grants all of them), not just
/// `settings:write` (#324).
pub(crate) fn require_full_authority(auth: &AuthContext, what: &str) -> Result<(), ApiError> {
    let all: Vec<String> = Permission::all_for(orbit_domain::UserRole::Owner)
        .into_iter()
        .map(str::to_string)
        .collect();
    if orbit_security::ungranted_permissions(&auth.permissions(), &all).is_empty() {
        Ok(())
    } else {
        Err(ApiError::forbidden(format!(
            "changing {what} requires every permission (an Owner)"
        )))
    }
}

/// Merge OIDC settings stored via the Settings UI into the environment-derived auth
/// config. Only applies in OIDC mode; environment values remain the fallback for a field
/// that is empty, unless somebody cleared it (see [`OIDC_CLEARABLE`]). A failed read is an
/// error, as for every other step of the start.
pub async fn apply_stored_oidc(
    store: &orbit_store::Store,
    auth: orbit_security::AuthConfig,
) -> orbit_store::StoreResult<orbit_security::AuthConfig> {
    if !matches!(auth.mode, orbit_security::AuthMode::Oidc) {
        return Ok(auth);
    }
    Ok(match store.get_platform_setting("oidc").await? {
        Some(row) => {
            let wanted = row["requireMappedGroup"] == true;
            let auth = merge_stored_oidc(auth, row);
            if wanted
                && auth
                    .oidc
                    .as_ref()
                    .is_some_and(|oidc| !oidc.require_mapped_group)
            {
                tracing::warn!(
                    "the saved sign-in settings require a mapped group, but they have no issuer and no mapping of their own, so the requirement is not in effect; turn it on again under Settings → Access → Policy"
                );
            }
            auth
        }
        None => auth,
    })
}

fn merge_stored_oidc(
    mut auth: orbit_security::AuthConfig,
    row: serde_json::Value,
) -> orbit_security::AuthConfig {
    auth.oidc = stored_over_environment(auth.oidc.take(), row);
    auth
}

/// The sign-in configuration with the stored `row` over the environment's: what a start
/// uses, and what the settings page shows for a row without an issuer.
fn stored_over_environment(
    env: Option<orbit_security::OidcConfig>,
    row: serde_json::Value,
) -> Option<orbit_security::OidcConfig> {
    let stored = match serde_json::from_value::<OidcSettings>(row.clone()) {
        Ok(stored) => stored,
        Err(error) => {
            tracing::error!(
                error = %crate::extract::redact_values(&error.to_string()),
                "the stored sign-in settings cannot be read; the environment's are used"
            );
            return env;
        }
    };
    let has_issuer = !stored.issuer.trim().is_empty();
    if !has_issuer && env.is_none() {
        return env;
    }
    let mut oidc = env.unwrap_or(orbit_security::OidcConfig {
        issuer: String::new(),
        audience: String::new(),
        jwks_url: String::new(),
        client_id: String::new(),
        client_secret: None,
        redirect_uri: String::new(),
        scopes: vec!["openid".into(), "profile".into(), "email".into()],
        auto_provision: true,
        default_role: orbit_domain::UserRole::Viewer,
        role_claim: "groups".into(),
        email_claim: "email".into(),
        group_roles: Vec::new(),
        team_groups: Vec::new(),
        auto_create_teams: false,
        require_mapped_group: false,
        sync_roles: false,
        require_verified_email: orbit_security::DEFAULT_REQUIRE_VERIFIED_EMAIL,
        clock_skew_seconds: 60,
    });
    let counts = |field: &str, empty: bool| oidc_sent(&row, field) || (has_issuer && !empty);
    if counts("groupRoles", stored.group_roles.is_empty()) {
        let mut mappings = Vec::new();
        for (group, role) in &stored.group_roles {
            match role.parse::<orbit_domain::UserRole>() {
                Ok(role) => mappings.push((group.clone(), role)),
                Err(_) => tracing::warn!(
                    group = %group,
                    role = %role,
                    "ignoring OIDC group mapping with an unknown role"
                ),
            }
        }
        oidc.group_roles = mappings;
    }
    // The settings hold one team per group, the environment may name more. A map that is
    // what the settings show of the environment's list was not changed by anybody, so the
    // whole list stays.
    let team_groups_of_env = oidc_defaults(Some(&oidc)).team_groups;
    if counts("teamGroups", stored.team_groups.is_empty())
        && stored.team_groups != team_groups_of_env
    {
        let mut mappings = Vec::new();
        for (group, value) in &stored.team_groups {
            match value.split_once(':') {
                Some((team, role))
                    if !team.trim().is_empty()
                        && matches!(role.trim(), "lead" | "member" | "viewer") =>
                {
                    mappings.push((
                        group.clone(),
                        team.trim().to_string(),
                        role.trim().to_string(),
                    ));
                }
                _ => tracing::warn!(group = %group, "ignoring invalid OIDC team mapping"),
            }
        }
        oidc.team_groups = mappings;
    }
    if counts("syncRoles", !stored.sync_roles) {
        oidc.sync_roles = stored.sync_roles;
    }
    // Without an issuer the environment's settings hold, except the mappings above that
    // somebody set or cleared: the page for them does not show whether there is an issuer.
    // The requirement on that page counts with them, as it only makes sign-in stricter
    // (#1022). Not without a mapping saved there: it was never in effect then, and at an
    // upgrade it would refuse everybody whose group only the row's unused mappings name.
    if !has_issuer {
        let mapped_here = |field: &str, empty: bool| oidc_sent(&row, field) && !empty;
        if stored.require_mapped_group
            && (mapped_here("groupRoles", stored.group_roles.is_empty())
                || mapped_here("teamGroups", stored.team_groups.is_empty()))
        {
            oidc.require_mapped_group = true;
        }
        return Some(oidc);
    }
    oidc.issuer = stored.issuer.trim().to_string();
    if !stored.audience.trim().is_empty() {
        oidc.audience = stored.audience.trim().to_string();
    }
    if oidc.audience.is_empty() {
        oidc.audience = oidc.issuer.clone();
    }
    if !stored.client_id.trim().is_empty() {
        oidc.client_id = stored.client_id.trim().to_string();
    }
    if oidc.client_id.is_empty() {
        oidc.client_id = oidc.audience.clone();
    }
    if !stored.redirect_uri.trim().is_empty() {
        oidc.redirect_uri = stored.redirect_uri.trim().to_string();
    }
    if !stored.scopes.trim().is_empty() {
        oidc.scopes = stored
            .scopes
            .split_whitespace()
            .map(str::to_string)
            .collect();
    }
    if !stored.jwks_url.trim().is_empty() {
        oidc.jwks_url = stored.jwks_url.trim().to_string();
    }
    if oidc.jwks_url.is_empty() {
        oidc.jwks_url = format!(
            "{}/.well-known/jwks.json",
            oidc.issuer.trim_end_matches('/')
        );
    }
    oidc.auto_provision = stored.auto_provision;
    oidc.default_role = stored
        .default_role
        .parse::<orbit_domain::UserRole>()
        .unwrap_or(orbit_domain::UserRole::Viewer);
    if !stored.role_claim.trim().is_empty() {
        oidc.role_claim = stored.role_claim.trim().to_string();
    }
    if !stored.email_claim.trim().is_empty() {
        oidc.email_claim = stored.email_claim.trim().to_string();
    }
    oidc.auto_create_teams = stored.auto_create_teams;
    oidc.require_mapped_group = stored.require_mapped_group;
    // Tighten only: a stored `false` means "not required by the Settings page" and
    // never lifts the environment requirement, which defaults to on (#325).
    if stored.require_verified_email {
        oidc.require_verified_email = true;
    }
    tracing::info!(issuer = %oidc.issuer, "applied OIDC settings from the database");
    Some(oidc)
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccessSettings {
    /// Non-admins only see resources owned by their access teams.
    pub team_isolation: bool,
}

fn access_settings(value: serde_json::Value) -> AccessSettings {
    AccessSettings {
        team_isolation: value
            .get("enabled")
            .and_then(|enabled| enabled.as_bool())
            .unwrap_or(true),
    }
}

#[utoipa::path(get, path = "/api/v1/settings/access", tag = "settings", responses((status = 200, body = AccessSettings)))]
pub async fn get_access(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<AccessSettings>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    Ok(Json(access_settings(
        state
            .store
            .get_platform_setting("team_isolation")
            .await?
            .unwrap_or_else(|| serde_json::json!({ "enabled": true })),
    )))
}

#[utoipa::path(put, path = "/api/v1/settings/access", tag = "settings", request_body = AccessSettings, responses((status = 200, body = AccessSettings)))]
pub async fn update_access(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiJson(body): ApiJson<AccessSettings>,
) -> Result<Json<AccessSettings>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    require_full_authority(&auth, "team isolation")?;
    let before = state
        .store
        .get_platform_setting("team_isolation")
        .await?
        .map(|value| access_settings(value).team_isolation);
    let value = serde_json::json!({ "enabled": body.team_isolation });
    state
        .store
        .set_platform_setting("team_isolation", &value, Some(auth.user_id))
        .await?;
    audit::record(
        &state,
        &auth,
        "settings.access.update",
        Some("platform_setting"),
        None,
        serde_json::json!({
            "before": { "teamIsolation": before },
            "after": { "teamIsolation": body.team_isolation },
        }),
    )
    .await;
    Ok(Json(body))
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HarnessSettings {
    /// Harness used when an execution/trigger does not select one.
    pub default_harness: Option<String>,
}

#[utoipa::path(get, path = "/api/v1/settings/harness", tag = "settings", responses((status = 200, body = HarnessSettings)))]
pub async fn get_harness(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<HarnessSettings>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    let value = state
        .store
        .get_platform_setting("harness_default")
        .await?
        .unwrap_or_else(|| serde_json::json!({}));
    Ok(Json(HarnessSettings {
        default_harness: value
            .get("default")
            .and_then(|value| value.as_str())
            .map(str::to_string),
    }))
}

#[utoipa::path(put, path = "/api/v1/settings/harness", tag = "settings", request_body = HarnessSettings, responses((status = 200, body = HarnessSettings)))]
pub async fn update_harness(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiJson(body): ApiJson<HarnessSettings>,
) -> Result<Json<HarnessSettings>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let before = state
        .store
        .get_platform_setting("harness_default")
        .await?
        .and_then(|value| {
            value
                .get("default")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });
    if let Some(harness) = &body.default_harness {
        // The same rule as the execution preflight: a default that cannot run would
        // only fail every run that falls back to it.
        let kind = crate::preflight::parse_harness("defaultHarness", harness)?;
        crate::preflight::require_harness_available_at(&state, auth.org_id, kind, "defaultHarness")
            .await?;
    }
    let value = serde_json::json!({ "default": body.default_harness });
    state
        .store
        .set_platform_setting("harness_default", &value, Some(auth.user_id))
        .await?;
    audit::record(
        &state,
        &auth,
        "settings.harness.update",
        Some("platform_setting"),
        None,
        serde_json::json!({
            "before": { "defaultHarness": before },
            "after": { "defaultHarness": body.default_harness },
        }),
    )
    .await;
    Ok(Json(body))
}

/// Platform-setting key holding the approvals policy.
pub const APPROVALS_SETTING_KEY: &str = "approvals";

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalsSettings {
    /// Four-eyes: the user who requested an execution cannot approve or reject the
    /// approvals that execution raises. Default `false`.
    #[serde(default)]
    pub approvals_require_different_approver: bool,
}

/// Read the approvals policy; missing or malformed values fall back to the default (off).
pub async fn load_approvals_settings(
    store: &orbit_store::Store,
) -> Result<ApprovalsSettings, ApiError> {
    let value = store.get_platform_setting(APPROVALS_SETTING_KEY).await?;
    Ok(value
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or(ApprovalsSettings {
            approvals_require_different_approver: false,
        }))
}

#[utoipa::path(get, path = "/api/v1/settings/approvals", tag = "settings", responses((status = 200, body = ApprovalsSettings)))]
pub async fn get_approvals(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<ApprovalsSettings>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    Ok(Json(load_approvals_settings(&state.store).await?))
}

#[utoipa::path(put, path = "/api/v1/settings/approvals", tag = "settings", request_body = ApprovalsSettings, responses((status = 200, body = ApprovalsSettings)))]
pub async fn update_approvals(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiJson(body): ApiJson<ApprovalsSettings>,
) -> Result<Json<ApprovalsSettings>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    require_full_authority(&auth, "approval settings")?;
    let value =
        serde_json::to_value(&body).map_err(|error| ApiError::bad_request(error.to_string()))?;
    state
        .store
        .set_platform_setting(APPROVALS_SETTING_KEY, &value, Some(auth.user_id))
        .await?;
    crate::audit::record(
        &state,
        &auth,
        "settings.approvals.updated",
        Some("settings"),
        None,
        serde_json::json!({
            "approvalsRequireDifferentApprover": body.approvals_require_different_approver,
        }),
    )
    .await;
    Ok(Json(body))
}

/// Platform-setting key holding what work the installation starts.
pub const WORK_SETTING_KEY: &str = "work";

#[derive(Debug, Clone, Default, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkSettings {
    /// Start work whose contract requires its stored report (`artifact_stored.v1`).
    /// Default `false`. Turn it on only when every API replica runs a release that has
    /// this setting: an earlier one ends such work as refused or failed. Turning it off
    /// starts no more of it; a run that was started is finished and decided.
    pub run_stored_reports: bool,
}

/// Read what work the installation starts; a missing or malformed value is off.
pub async fn load_work_settings(store: &orbit_store::Store) -> Result<WorkSettings, ApiError> {
    let value = store.get_platform_setting(WORK_SETTING_KEY).await?;
    Ok(value
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default())
}

#[utoipa::path(get, path = "/api/v1/settings/work", tag = "settings", responses((status = 200, body = WorkSettings)))]
pub async fn get_work(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<WorkSettings>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    Ok(Json(load_work_settings(&state.store).await?))
}

#[utoipa::path(put, path = "/api/v1/settings/work", tag = "settings", request_body = WorkSettings, responses((status = 200, body = WorkSettings)))]
pub async fn update_work(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiJson(body): ApiJson<WorkSettings>,
) -> Result<Json<WorkSettings>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    require_full_authority(&auth, "work settings")?;
    let before = load_work_settings(&state.store).await?;
    let value =
        serde_json::to_value(&body).map_err(|error| ApiError::bad_request(error.to_string()))?;
    state
        .store
        .set_platform_setting(WORK_SETTING_KEY, &value, Some(auth.user_id))
        .await?;
    audit::record(
        &state,
        &auth,
        "settings.work.update",
        Some("platform_setting"),
        None,
        serde_json::json!({ "before": before, "after": body }),
    )
    .await;
    Ok(Json(body))
}

#[cfg(test)]
mod oidc_defaults_tests {
    use super::oidc_settings_or_defaults;

    /// A wrongly typed value may be a credential in the wrong field: the error names its
    /// kind, never the value (rule 4).
    #[test]
    fn a_wrongly_typed_setting_is_not_echoed() {
        let issue = super::merge_oidc_settings(
            None,
            serde_json::json!({ "autoProvision": "sk-misplaced-value" }),
            None,
        )
        .unwrap_err();
        assert!(
            !issue.message.contains("sk-misplaced-value"),
            "{}",
            issue.message
        );
        assert!(
            issue.message.contains("invalid type: string"),
            "{}",
            issue.message
        );
    }

    /// A first save that sends only some fields keeps the defaults `GET` showed for the
    /// rest: it used to merge onto `{}`, which stored `autoProvision: false`, empty
    /// scopes and claims, and so turned provisioning off at the next sign-in.
    #[test]
    fn a_first_partial_save_keeps_the_defaults() {
        let merged = super::merge_oidc_settings(
            None,
            serde_json::json!({ "issuer": "https://idp.example.test" }),
            None,
        )
        .unwrap();
        let defaults = oidc_settings_or_defaults(None, None);
        assert_eq!(merged.issuer, "https://idp.example.test");
        assert!(merged.auto_provision);
        assert_eq!(merged.scopes, defaults.scopes);
        assert_eq!(merged.default_role, defaults.default_role);
        assert_eq!(merged.role_claim, defaults.role_claim);
        assert_eq!(merged.email_claim, defaults.email_claim);
        assert_eq!(
            merged.require_verified_email,
            defaults.require_verified_email
        );
    }

    #[test]
    fn nothing_stored_reads_as_the_defaults() {
        let settings = oidc_settings_or_defaults(None, None);
        assert_eq!(settings.scopes, "openid profile email");
        assert!(settings.auto_provision);
        assert_eq!(settings.default_role, "viewer");
        assert_eq!(settings.role_claim, "groups");
        assert_eq!(settings.email_claim, "email");
        assert_eq!(
            settings.require_verified_email,
            orbit_security::DEFAULT_REQUIRE_VERIFIED_EMAIL
        );
        let stored = oidc_settings_or_defaults(
            Some(serde_json::json!({
                "issuer": "https://idp.example.test",
                "scopes": "openid",
            })),
            None,
        );
        assert_eq!(stored.issuer, "https://idp.example.test");
        assert_eq!(stored.scopes, "openid");
        assert_eq!(
            oidc_settings_or_defaults(Some(serde_json::json!("not settings")), None).scopes,
            "openid profile email"
        );
    }

    /// With OIDC configured in the environment and nothing stored, `GET` shows the
    /// environment's values and a first partial save merges onto them: it used to merge
    /// onto the built-in defaults, so saving only the issuer stored `autoProvision:
    /// true` over `ORBIT_OIDC_AUTO_PROVISION=false`, without counting as a change of
    /// that trust field.
    #[test]
    fn nothing_stored_reads_as_the_environment() {
        let env = orbit_security::OidcConfig {
            issuer: "https://idp.example.test".into(),
            audience: "orbit-api".into(),
            jwks_url: "https://idp.example.test/jwks".into(),
            client_id: "orbit-web".into(),
            client_secret: Some("not-shown".into()),
            redirect_uri: "https://orbit.example.test/auth/callback".into(),
            scopes: vec!["openid".into(), "email".into()],
            auto_provision: false,
            default_role: orbit_domain::UserRole::Operator,
            role_claim: "roles".into(),
            email_claim: "preferred_username".into(),
            group_roles: vec![("admins".into(), orbit_domain::UserRole::Admin)],
            team_groups: vec![("ops".into(), "platform".into(), "member".into())],
            auto_create_teams: true,
            require_mapped_group: true,
            sync_roles: true,
            require_verified_email: false,
            clock_skew_seconds: 60,
        };
        let shown = oidc_settings_or_defaults(None, Some(&env));
        assert_eq!(shown.issuer, "https://idp.example.test");
        assert_eq!(shown.audience, "orbit-api");
        assert_eq!(shown.client_id, "orbit-web");
        assert_eq!(shown.scopes, "openid email");
        assert!(!shown.auto_provision);
        assert_eq!(shown.default_role, "operator");
        assert_eq!(shown.role_claim, "roles");
        assert_eq!(shown.email_claim, "preferred_username");
        assert_eq!(shown.group_roles["admins"], "admin");
        assert_eq!(shown.team_groups["ops"], "platform:member");
        assert!(shown.auto_create_teams && shown.require_mapped_group && shown.sync_roles);
        assert!(!shown.require_verified_email);
        assert!(!serde_json::to_string(&shown).unwrap().contains("not-shown"));

        let merged = super::merge_oidc_settings(
            None,
            serde_json::json!({ "issuer": "https://idp.example.test" }),
            Some(&env),
        )
        .unwrap();
        assert!(!merged.auto_provision);
        assert_eq!(merged.default_role, "operator");
        assert!(super::changed_oidc_trust_fields(None, &merged, Some(&env)).is_empty());
        let enabled = super::merge_oidc_settings(
            None,
            serde_json::json!({ "autoProvision": true }),
            Some(&env),
        )
        .unwrap();
        assert_eq!(
            super::changed_oidc_trust_fields(None, &enabled, Some(&env)),
            vec!["autoProvision"]
        );
    }
}

#[cfg(test)]
mod verified_email_tests {
    use super::*;
    use orbit_security::{AuthConfig, AuthMode, DevAuthConfig, OidcConfig};

    fn stored(require_verified_email: Option<bool>) -> serde_json::Value {
        let mut value = serde_json::json!({ "issuer": "https://idp.example" });
        if let Some(flag) = require_verified_email {
            value["requireVerifiedEmail"] = flag.into();
        }
        value
    }

    fn auth(env_requires: Option<bool>) -> AuthConfig {
        AuthConfig {
            mode: AuthMode::Oidc,
            dev: DevAuthConfig {
                email: String::new(),
                display_name: String::new(),
                role: orbit_domain::UserRole::Viewer,
                allow_anonymous: false,
                dev_token: String::new(),
            },
            oidc: env_requires.map(|require_verified_email| OidcConfig {
                issuer: "https://idp.example".into(),
                audience: "orbit".into(),
                jwks_url: "https://idp.example/jwks".into(),
                client_id: "orbit".into(),
                client_secret: None,
                redirect_uri: "http://localhost/auth/callback".into(),
                scopes: vec!["openid".into()],
                auto_provision: true,
                default_role: orbit_domain::UserRole::Viewer,
                role_claim: "groups".into(),
                email_claim: "email".into(),
                group_roles: Vec::new(),
                team_groups: Vec::new(),
                auto_create_teams: false,
                require_mapped_group: false,
                sync_roles: false,
                require_verified_email,
                clock_skew_seconds: 60,
            }),
            allow_api_tokens: true,
        }
    }

    fn effective(env_requires: Option<bool>, stored_flag: Option<bool>) -> bool {
        merge_stored_oidc(auth(env_requires), stored(stored_flag))
            .oidc
            .unwrap()
            .require_verified_email
    }

    #[test]
    fn verified_email_is_required_by_default() {
        const { assert!(orbit_security::DEFAULT_REQUIRE_VERIFIED_EMAIL) };
        // Configured only from the Settings page: the built-in default applies.
        assert!(effective(None, None));
        assert!(effective(None, Some(false)));
    }

    #[test]
    fn stored_settings_only_tighten_the_requirement() {
        // A stored `false` (including settings saved before this default) never lifts
        // the environment requirement.
        assert!(effective(Some(true), Some(false)));
        assert!(effective(Some(true), None));
        // Only the environment can turn it off; the Settings page can turn it on.
        assert!(!effective(Some(false), Some(false)));
        assert!(effective(Some(false), Some(true)));
    }

    /// What somebody cleared stays cleared at the next start. An empty value that nobody
    /// sent, as older releases stored it, leaves the environment's in place: taking it for a
    /// choice would lock out the people whose only group is mapped there.
    #[test]
    fn a_cleared_mapping_stays_cleared() {
        let mut auth = auth(Some(true));
        let env = auth.oidc.as_mut().unwrap();
        env.group_roles = vec![("admins".into(), orbit_domain::UserRole::Owner)];
        env.team_groups = vec![
            ("ops".into(), "platform".into(), "member".into()),
            ("ops".into(), "sre".into(), "lead".into()),
        ];
        env.sync_roles = true;
        let (groups, teams) = (env.group_roles.clone(), env.team_groups.clone());
        // Without an issuer the environment's connection holds, and so do the mappings that
        // nobody touched.
        for issuer in ["https://idp.example", ""] {
            let mut row = serde_json::json!({
                "issuer": issuer, "groupRoles": {}, "teamGroups": {}, "syncRoles": false,
            });
            let kept = merge_stored_oidc(auth.clone(), row.clone()).oidc.unwrap();
            assert_eq!((&kept.group_roles, &kept.team_groups), (&groups, &teams));
            assert!(kept.sync_roles);

            row[OIDC_SENT_KEY] = serde_json::json!(OIDC_CLEARABLE);
            let cleared = merge_stored_oidc(auth.clone(), row.clone()).oidc.unwrap();
            assert!(
                cleared.group_roles.is_empty() && cleared.team_groups.is_empty(),
                "issuer {issuer:?}"
            );
            assert!(!cleared.sync_roles);
            assert_eq!(cleared.issuer, "https://idp.example");

            row["groupRoles"] = serde_json::json!({ "ops": "viewer" });
            let one_left = merge_stored_oidc(auth.clone(), row).oidc.unwrap();
            assert_eq!(
                one_left.group_roles,
                vec![("ops".to_string(), orbit_domain::UserRole::Viewer)]
            );
        }
    }

    /// The page holds one team per group. A save of another field leaves the second team
    /// the environment names for a group; a changed map still replaces the list.
    #[test]
    fn a_save_keeps_every_team_the_environment_names() {
        let mut auth = auth(Some(true));
        let env = auth.oidc.as_mut().unwrap();
        env.team_groups = vec![
            ("ops".into(), "platform".into(), "member".into()),
            ("ops".into(), "sre".into(), "lead".into()),
        ];
        let teams = env.team_groups.clone();
        let mut row = serde_json::to_value(oidc_defaults(auth.oidc.as_ref())).unwrap();
        row["scopes"] = serde_json::json!("openid");
        row[OIDC_SENT_KEY] = serde_json::json!(OIDC_CLEARABLE);
        let saved = merge_stored_oidc(auth.clone(), row.clone()).oidc.unwrap();
        assert_eq!(saved.team_groups, teams);
        assert_eq!(saved.scopes, ["openid"]);
        row["teamGroups"] = serde_json::json!({ "ops": "platform:lead" });
        let changed = merge_stored_oidc(auth, row).oidc.unwrap();
        assert_eq!(
            changed.team_groups,
            [(
                "ops".to_string(),
                "platform".to_string(),
                "lead".to_string()
            )]
        );
    }

    /// The environment of the tests below: every value differs from the built-in default
    /// and from [`stale_row`].
    fn environment() -> AuthConfig {
        let mut auth = auth(Some(false));
        let env = auth.oidc.as_mut().unwrap();
        env.audience = "orbit-api".into();
        env.scopes = vec!["openid".into(), "email".into()];
        env.auto_provision = false;
        env.default_role = orbit_domain::UserRole::Operator;
        env.role_claim = "roles".into();
        env.email_claim = "preferred_username".into();
        env.group_roles = vec![("admins".into(), orbit_domain::UserRole::Admin)];
        env.team_groups = vec![("ops".into(), "platform".into(), "member".into())];
        auth
    }

    /// A row as older releases could store it on a first save: no issuer, and a value
    /// for every field.
    fn stale_row() -> serde_json::Value {
        serde_json::json!({
            "issuer": "", "clientId": "stale-client", "redirectUri": "https://stale.example/cb",
            "scopes": "openid stale", "audience": "stale-audience",
            "jwksUrl": "https://stale.example/jwks", "autoProvision": true,
            "defaultRole": "admin", "roleClaim": "stale-roles", "emailClaim": "stale-email",
            "groupRoles": { "stale": "owner" }, "teamGroups": { "stale": "stale:lead" },
            "autoCreateTeams": true, "requireMappedGroup": true, "syncRoles": true,
            "requireVerifiedEmail": true,
        })
    }

    /// #1022: the page showed the values of a row without an issuer, which sign-in does
    /// not use. What it shows is what sign-in uses, field by field.
    #[test]
    fn a_row_without_an_issuer_shows_what_sign_in_uses() {
        let auth = environment();
        let env = auth.oidc.clone();
        for sent in [serde_json::json!([]), serde_json::json!(OIDC_CLEARABLE)] {
            let mut row = stale_row();
            row[OIDC_SENT_KEY] = sent.clone();
            let used = merge_stored_oidc(auth.clone(), row.clone()).oidc.unwrap();
            let shown = oidc_settings_or_defaults(Some(row), env.as_ref());
            assert_eq!(shown.issuer, used.issuer, "sent {sent}");
            assert_eq!(shown.client_id, used.client_id);
            assert_eq!(shown.redirect_uri, used.redirect_uri);
            assert_eq!(shown.scopes, used.scopes.join(" "));
            assert_eq!(shown.audience, used.audience);
            assert_eq!(shown.jwks_url, used.jwks_url);
            assert_eq!(shown.auto_provision, used.auto_provision, "sent {sent}");
            assert_eq!(shown.default_role, used.default_role.as_str());
            assert_eq!(shown.role_claim, used.role_claim);
            assert_eq!(shown.email_claim, used.email_claim);
            let roles: Vec<_> = shown.group_roles.iter().collect();
            let used_roles: Vec<_> = used
                .group_roles
                .iter()
                .map(|(g, r)| (g, r.as_str()))
                .collect();
            assert_eq!(
                roles
                    .iter()
                    .map(|(g, r)| (*g, r.as_str()))
                    .collect::<Vec<_>>(),
                used_roles,
                "sent {sent}"
            );
            assert_eq!(
                shown
                    .team_groups
                    .iter()
                    .map(|(g, v)| format!("{g}={v}"))
                    .collect::<Vec<_>>(),
                used.team_groups
                    .iter()
                    .map(|(g, t, r)| format!("{g}={t}:{r}"))
                    .collect::<Vec<_>>(),
                "sent {sent}"
            );
            assert_eq!(
                shown.auto_create_teams, used.auto_create_teams,
                "sent {sent}"
            );
            assert_eq!(
                shown.require_mapped_group, used.require_mapped_group,
                "sent {sent}"
            );
            assert_eq!(shown.sync_roles, used.sync_roles, "sent {sent}");
            assert_eq!(shown.require_verified_email, used.require_verified_email);
        }
    }

    /// A save onto such a row goes on from what the page showed, so the values nobody
    /// saw never come into effect, and what was saved does at the next start.
    #[test]
    fn a_save_onto_a_row_without_an_issuer_starts_from_what_is_in_effect() {
        let auth = environment();
        let env = auth.oidc.as_ref();
        let before = merge_stored_oidc(auth.clone(), stale_row()).oidc.unwrap();
        let shown = oidc_settings_or_defaults(Some(stale_row()), env);
        let merged = merge_oidc_settings(
            Some(stale_row()),
            serde_json::json!({ "scopes": "openid" }),
            env,
        )
        .unwrap();
        assert!(changed_oidc_trust_fields(Some(&shown), &merged, env).is_empty());
        let after = merge_stored_oidc(auth.clone(), serde_json::to_value(&merged).unwrap())
            .oidc
            .unwrap();
        assert_eq!(after.scopes, vec!["openid".to_string()]);
        let mut expected = before.clone();
        expected.scopes = after.scopes.clone();
        assert_eq!(format!("{after:?}"), format!("{expected:?}"));

        // Turning the requirement on now takes effect, and counts as the change it is.
        let required = merge_oidc_settings(
            Some(stale_row()),
            serde_json::json!({ "requireMappedGroup": true }),
            env,
        )
        .unwrap();
        assert_eq!(
            changed_oidc_trust_fields(Some(&shown), &required, env),
            vec!["requireMappedGroup"]
        );
        let after = merge_stored_oidc(auth, serde_json::to_value(&required).unwrap())
            .oidc
            .unwrap();
        assert!(after.require_mapped_group && !after.auto_provision);
    }

    /// A saved requirement counts without an issuer when a mapping saved with it does:
    /// it only makes sign-in stricter. With the environment's mappings alone it stays
    /// off, as it was: nobody may have a group mapped there.
    #[test]
    fn a_saved_requirement_counts_with_a_saved_mapping() {
        let required = |row: serde_json::Value| {
            merge_stored_oidc(environment(), row)
                .oidc
                .unwrap()
                .require_mapped_group
        };
        for issuer in ["https://idp.example", ""] {
            let mut row = serde_json::json!({
                "issuer": issuer, "requireMappedGroup": true, "groupRoles": { "ops": "viewer" },
            });
            row[OIDC_SENT_KEY] = serde_json::json!(["groupRoles"]);
            assert!(required(row.clone()), "issuer {issuer:?}");
            row["groupRoles"] = serde_json::json!({});
            row["teamGroups"] = serde_json::json!({ "ops": "platform:member" });
            row[OIDC_SENT_KEY] = serde_json::json!(["teamGroups"]);
            assert!(required(row), "issuer {issuer:?}");
        }
        assert!(!required(stale_row()));
        let mut cleared = stale_row();
        cleared["groupRoles"] = serde_json::json!({});
        cleared[OIDC_SENT_KEY] = serde_json::json!(["groupRoles"]);
        assert!(!required(cleared));
    }

    /// An API that cannot read the saved sign-in rules must not start without them.
    #[tokio::test]
    async fn a_failed_read_of_the_stored_settings_is_an_error() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://127.0.0.1:1/none")
            .unwrap();
        pool.close().await;
        let store = orbit_store::Store::new(pool, None);
        assert!(apply_stored_oidc(&store, auth(Some(true))).await.is_err());
    }
}

#[cfg(test)]
mod ceiling_tests {
    use super::*;

    fn settings(default_role: &str, groups: &[(&str, &str)]) -> OidcSettings {
        let mut value = serde_json::json!({
            "defaultRole": default_role,
            "groupRoles": groups.iter().map(|(g, r)| (g.to_string(), serde_json::json!(r))).collect::<serde_json::Map<_, _>>(),
        });
        // Every other field takes its serde default.
        value["issuer"] = serde_json::json!("https://idp.example.com");
        serde_json::from_value(value).unwrap()
    }

    fn delegated_admin() -> AuthContext {
        AuthContext {
            user_id: uuid::Uuid::now_v7(),
            org_id: uuid::Uuid::now_v7(),
            email: "delegate@test.local".into(),
            display_name: "Delegate".into(),
            role: orbit_domain::UserRole::Viewer,
            method: orbit_security::AuthMethod::Dev,
            // A custom role: settings administration without everything else.
            scopes: vec![
                "settings:read".into(),
                "settings:write".into(),
                "members:read".into(),
            ],
            token_id: None,
        }
    }

    fn owner() -> AuthContext {
        AuthContext {
            scopes: vec![],
            role: orbit_domain::UserRole::Owner,
            ..delegated_admin()
        }
    }

    /// #324: settings:write alone cannot map sign-ins to a role above the caller's own.
    #[test]
    fn delegated_admins_cannot_raise_oidc_roles() {
        let before = settings("viewer", &[]);
        let raise_default = settings("owner", &[]);
        assert!(
            require_oidc_role_ceiling(&delegated_admin(), Some(&before), &raise_default).is_err()
        );
        let raise_group = settings("viewer", &[("my-group", "admin")]);
        assert!(
            require_oidc_role_ceiling(&delegated_admin(), Some(&before), &raise_group).is_err()
        );
        assert!(require_oidc_role_ceiling(&owner(), Some(&before), &raise_group).is_ok());
    }

    #[test]
    fn unchanged_mappings_do_not_block_other_edits() {
        // An Owner configured these; a delegated admin may still edit other fields.
        let before = settings("operator", &[("admins", "owner")]);
        let next = settings("operator", &[("admins", "owner")]);
        assert!(require_oidc_role_ceiling(&delegated_admin(), Some(&before), &next).is_ok());
        // Adding a new owner mapping is still refused.
        let next = settings("operator", &[("admins", "owner"), ("mine", "owner")]);
        assert!(require_oidc_role_ceiling(&delegated_admin(), Some(&before), &next).is_err());
    }

    /// #387: whom ORBIT trusts for sign-in is an Owner decision, not a settings:write one.
    #[test]
    fn trust_fields_need_full_authority() {
        let before = settings("viewer", &[]);
        assert!(changed_oidc_trust_fields(Some(&before), &before.clone(), None).is_empty());
        type Edit = fn(&mut OidcSettings);
        let edits: [(&str, Edit); 13] = [
            ("issuer", |s| s.issuer = "https://evil.example.com".into()),
            ("jwksUrl", |s| {
                s.jwks_url = "https://evil.example.com/jwks".into()
            }),
            ("audience", |s| s.audience = "other".into()),
            ("clientId", |s| s.client_id = "other".into()),
            ("redirectUri", |s| {
                s.redirect_uri = "https://evil.example.com/cb".into()
            }),
            ("emailClaim", |s| {
                s.email_claim = "preferred_username".into()
            }),
            ("roleClaim", |s| s.role_claim = "roles".into()),
            ("autoProvision", |s| s.auto_provision = !s.auto_provision),
            ("syncRoles", |s| s.sync_roles = !s.sync_roles),
            ("requireVerifiedEmail", |s| {
                s.require_verified_email = !s.require_verified_email
            }),
            ("requireMappedGroup", |s| {
                s.require_mapped_group = !s.require_mapped_group
            }),
            ("teamGroups", |s| {
                s.team_groups.insert("mine".into(), "ops:lead".into());
            }),
            ("autoCreateTeams", |s| {
                s.auto_create_teams = !s.auto_create_teams
            }),
        ];
        for (field, edit) in edits {
            let mut next = before.clone();
            edit(&mut next);
            assert_eq!(
                changed_oidc_trust_fields(Some(&before), &next, None),
                vec![field]
            );
        }
        // Whitespace-only differences are not a change.
        let mut next = before.clone();
        next.issuer = format!(" {} ", before.issuer);
        assert!(changed_oidc_trust_fields(Some(&before), &next, None).is_empty());
        // Role mappings and scopes stay under the #324 ceiling instead.
        let mut next = settings("operator", &[("ops", "viewer")]);
        next.scopes = "openid email".into();
        assert!(changed_oidc_trust_fields(Some(&before), &next, None).is_empty());
        // Nothing stored yet: a first save that configures an issuer changes it alone.
        let first = merge_oidc_settings(None, serde_json::json!({ "issuer": before.issuer }), None)
            .unwrap();
        assert_eq!(
            changed_oidc_trust_fields(None, &first, None),
            vec!["issuer"]
        );
    }

    #[test]
    fn organization_toggles_need_every_permission() {
        assert!(require_full_authority(&delegated_admin(), "team isolation").is_err());
        assert!(require_full_authority(&owner(), "team isolation").is_ok());
    }
}
