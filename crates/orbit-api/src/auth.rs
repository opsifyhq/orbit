use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;

use orbit_domain::UserRole;
use orbit_security::{bearer_token, hash_api_token, highest_mapped_role, AuthContext, AuthMethod};
use orbit_store::identity::OidcWrite;

use crate::error::ApiError;
use crate::state::AppState;

/// Authenticate the request and insert an [`AuthContext`] into extensions.
pub async fn require_auth(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let header = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    let token = bearer_token(header);
    let context = resolve(&state, token).await?;
    request.extensions_mut().insert(context);
    Ok(next.run(request).await)
}

async fn resolve(state: &AppState, token: Option<&str>) -> Result<AuthContext, ApiError> {
    // 1) ORBIT API tokens (works in every auth mode).
    if let Some(token) = token {
        if state.auth.allow_api_tokens && token.starts_with("orbit_sk_") {
            return resolve_api_token(state, token).await;
        }
    }

    match state.auth.mode {
        orbit_security::AuthMode::Dev => resolve_dev(state, token),
        orbit_security::AuthMode::Oidc => resolve_oidc(state, token).await,
    }
}

fn resolve_dev(state: &AppState, token: Option<&str>) -> Result<AuthContext, ApiError> {
    let dev = state
        .dev_identity
        .as_ref()
        .ok_or_else(|| ApiError::internal("dev identity was not initialized"))?;
    let dev_token = token.is_some_and(|t| constant_time_eq(t, &state.auth.dev.dev_token));
    let anonymous = state.auth.dev.allow_anonymous;
    // With anonymous access disabled only the exact dev token authenticates (a missing
    // or wrong token is rejected). With anonymous access enabled any request, including
    // one carrying a non-dev token, is accepted so the web app works without token
    // plumbing.
    if !dev_token && !anonymous {
        return Err(ApiError::unauthorized("authentication required"));
    }
    Ok(AuthContext {
        user_id: dev.user_id,
        org_id: dev.org_id,
        email: dev.email.clone(),
        display_name: dev.display_name.clone(),
        role: dev.role,
        method: if token.is_some() {
            AuthMethod::Dev
        } else {
            AuthMethod::Anonymous
        },
        scopes: vec![],
        token_id: None,
    })
}

/// Constant-time string equality (length is not hidden; the dev token length is not secret).
fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn resolve_api_token(state: &AppState, token: &str) -> Result<AuthContext, ApiError> {
    let hash = hash_api_token(token);
    let owner = state
        .store
        .find_api_token_by_hash(&hash)
        .await?
        .ok_or_else(|| ApiError::unauthorized("invalid API token"))?;
    let record = owner.token;
    if let Some(expires_at) = record.expires_at {
        if expires_at < chrono::Utc::now() {
            return Err(ApiError::unauthorized("API token has expired"));
        }
    }
    if owner.user_status != "active" {
        return Err(ApiError::forbidden("user is disabled"));
    }
    let (role, role_scopes) = resolve_role(state, record.org_id, &owner.user_role).await?;
    // Token scopes are bounded by the owner's CURRENT role so demotion takes effect
    // immediately. An empty stored list keeps meaning "whatever the role grants".
    let scopes = if record.scopes.is_empty() {
        role_scopes
    } else {
        let held: Vec<String> = if role_scopes.is_empty() {
            orbit_security::Permission::all_for(role)
                .into_iter()
                .map(str::to_string)
                .collect()
        } else {
            role_scopes
        };
        let bounded = orbit_security::intersect_scopes(&record.scopes, &held);
        if bounded.is_empty() {
            // An empty list would fall back to the full role set, so deny explicitly.
            return Err(ApiError::forbidden(
                "API token has no permissions under the owner's current role",
            ));
        }
        bounded
    };
    // Only when the stored time is stale, as for worker tokens (`worker_auth.rs`): the
    // store throttles the write too, but this also saves a task and a query on most
    // requests (#447).
    let stale = record
        .last_used_at
        .is_none_or(|used| chrono::Utc::now() - used > chrono::Duration::seconds(60));
    if stale {
        let store = state.store.clone();
        let token_id = record.id;
        tokio::spawn(async move {
            let _ = store.touch_api_token(token_id).await;
        });
    }
    Ok(AuthContext {
        user_id: record.user_id,
        org_id: record.org_id,
        email: record.user_email,
        display_name: owner.user_display_name,
        role,
        method: AuthMethod::ApiToken,
        scopes,
        token_id: Some(record.id),
    })
}

async fn resolve_oidc(state: &AppState, token: Option<&str>) -> Result<AuthContext, ApiError> {
    let validator = state
        .jwt
        .as_ref()
        .ok_or_else(|| ApiError::internal("OIDC validator is not configured"))?;
    let token = token.ok_or_else(|| ApiError::unauthorized("bearer token required"))?;
    let identity = validator.validate(token).await?;
    let oidc = state
        .auth
        .oidc
        .as_ref()
        .ok_or_else(|| ApiError::internal("OIDC config missing"))?;
    // Only mappings that are explicitly configured can grant a role. With no match we
    // fall back to the configured default role.
    let mapped_role = highest_mapped_role(&identity.groups, &oidc.group_roles);
    let mapped_team = identity.groups.iter().any(|group| {
        oidc.team_groups
            .iter()
            .any(|(mapped, _, _)| mapped == group)
    });
    if oidc.require_mapped_group && mapped_role.is_none() && !mapped_team {
        return Err(ApiError::forbidden(
            "your OIDC account is not authorized for this ORBIT installation",
        ));
    }
    let target_role = mapped_role.unwrap_or(oidc.default_role);

    let user = match state
        .store
        .get_user_by_oidc(&identity.issuer, &identity.subject)
        .await?
    {
        Some(user) => {
            // Only a matched group mapping may change an existing user's role; unmapped
            // groups or a missing claim keep manually assigned (and custom) roles.
            if let Some(new_role) = synced_role(
                &user.role,
                mapped_role,
                oidc.sync_roles,
                !identity.groups.is_empty(),
            ) {
                // The store refuses to take the owner role from the last active owner.
                // That owner signs in with the role kept, so the organization is not
                // left without an owner and the owner is not locked out; a later request
                // tries again. Every request of an OIDC user comes through here, so the
                // case is found with a plain read first: only a change that can go
                // ahead takes the owner rows' locks.
                let last_owner = user.role == "owner"
                    && user.status == "active"
                    && state
                        .store
                        .count_other_active_owners(user.org_id, user.id)
                        .await?
                        == 0;
                if last_owner {
                    note_kept_owner(user.id, new_role);
                    user
                } else {
                    tracing::info!(
                        user_id = %user.id,
                        from = %user.role,
                        to = %new_role.as_str(),
                        "syncing OIDC role from group mapping"
                    );
                    match state
                        .store
                        .set_user_role(user.org_id, user.id, new_role)
                        .await
                    {
                        Ok(updated) => {
                            record_sign_in_change(
                                state,
                                &updated,
                                "user.role_changed",
                                ("user", updated.id),
                                serde_json::json!({
                                    "role": updated.role,
                                    "name": updated.display_name,
                                    "previous": user.role,
                                }),
                            )
                            .await;
                            updated
                        }
                        // Another owner left between the read and the lock (the store's
                        // only conflict here).
                        Err(orbit_store::StoreError::Conflict(_)) => {
                            note_kept_owner(user.id, new_role);
                            user
                        }
                        Err(err) => return Err(err.into()),
                    }
                }
            } else {
                user
            }
        }
        None => {
            // Somebody added by an administrator gets in without auto-provisioning too.
            let links =
                links_existing_user(state, &identity.subject, identity.email.as_deref()).await?;
            if !oidc.auto_provision && !links {
                return Err(not_provisioned());
            }
            // Auto-provisioning on first login (People → Add person, `POST /users`, is the
            // other path). Count all orgs and hold the lock until the insert so concurrent
            // first logins cannot exceed the seats. A login that links a pre-provisioned
            // user (same email, decided under the lock) adds no seat, so it is not refused
            // at the limit (#396).
            let seat_limit = state.license_limit_lock("seats").await?;
            // Asked again under the lock.
            if seat_limit.is_some()
                && !links_existing_user(state, &identity.subject, identity.email.as_deref()).await?
            {
                state.enforce_seat_limit().await?;
            }
            let link_by_email =
                may_link_by_email(identity.email_verified, oidc.require_verified_email);
            match state
                .store
                .upsert_oidc_user(
                    state.default_org_id,
                    &identity.issuer,
                    &identity.subject,
                    identity.email.as_deref(),
                    identity.name.as_deref(),
                    target_role,
                    link_by_email,
                    oidc.auto_provision,
                )
                .await
            {
                Ok((user, write)) => {
                    let action = match write {
                        OidcWrite::None => None,
                        OidcWrite::Linked => Some("user.linked"),
                        OidcWrite::Created => Some("user.created"),
                    };
                    if let Some(action) = action {
                        record_sign_in_change(
                            state,
                            &user,
                            action,
                            ("user", user.id),
                            serde_json::json!({
                                "name": user.display_name,
                                "email": user.email,
                                "role": user.role,
                            }),
                        )
                        .await;
                    }
                    user
                }
                Err(orbit_store::StoreError::NotFound(_)) => return Err(not_provisioned()),
                Err(orbit_store::StoreError::Conflict(message)) => {
                    tracing::warn!(
                        issuer = %identity.issuer,
                        subject = %identity.subject,
                        "refused OIDC login: {message}"
                    );
                    return Err(ApiError::forbidden(message));
                }
                Err(error) => return Err(error.into()),
            }
        }
    };
    if user.status != "active" {
        return Err(ApiError::forbidden("user is disabled"));
    }
    if !identity.groups.is_empty() && !oidc.team_groups.is_empty() {
        if let Err(error) = sync_oidc_teams(state, &user, &identity.groups).await {
            tracing::warn!(%error, "OIDC access-team sync failed");
        }
    }
    let (role, scopes) = resolve_role(state, user.org_id, &user.role).await?;
    Ok(AuthContext {
        user_id: user.id,
        org_id: user.org_id,
        email: user.email,
        display_name: user.display_name,
        role,
        method: AuthMethod::Oidc,
        scopes,
        token_id: None,
    })
}

fn not_provisioned() -> ApiError {
    ApiError::forbidden("your identity is not provisioned in this ORBIT instance")
}

/// The audit entry of a change a sign-in made, the same one as for that change by hand,
/// with the user who signed in as its actor.
async fn record_sign_in_change(
    state: &AppState,
    user: &orbit_store::User,
    action: &str,
    (target_type, target_id): (&str, uuid::Uuid),
    mut metadata: serde_json::Value,
) {
    metadata["source"] = "oidc".into();
    let auth = AuthContext {
        user_id: user.id,
        org_id: user.org_id,
        email: user.email.clone(),
        display_name: user.display_name.clone(),
        role: UserRole::Viewer,
        method: AuthMethod::Oidc,
        scopes: vec![],
        token_id: None,
    };
    crate::audit::record(
        state,
        &auth,
        action,
        Some(target_type),
        Some(target_id),
        metadata,
    )
    .await;
}

/// Whether an OIDC first login would bind an existing user row instead of inserting
/// one. Mirrors the email normalisation in `Store::upsert_oidc_user`; any existing row
/// with that email (linkable or refused) means no new seat is consumed.
async fn links_existing_user(
    state: &AppState,
    subject: &str,
    email: Option<&str>,
) -> Result<bool, ApiError> {
    let email = email
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(subject)
        .to_lowercase();
    Ok(state
        .store
        .get_user_by_email(state.default_org_id, &email)
        .await?
        .is_some())
}

fn team_role_rank(role: &str) -> u8 {
    match role {
        "lead" => 3,
        "member" => 2,
        "viewer" => 1,
        _ => 0,
    }
}

/// For each mapped team slug the user's groups reach: the highest role any of those
/// groups grants and the group that grants it (the name an auto-created team gets).
/// Independent of the order of the mapping and of the groups claim (#437).
fn mapped_team_roles<'a>(
    team_groups: &'a [(String, String, String)],
    groups: &[String],
) -> std::collections::BTreeMap<&'a str, (&'a str, &'a str)> {
    let mut roles: std::collections::BTreeMap<&str, (&str, &str)> = Default::default();
    for (group, slug, role) in team_groups {
        if !groups.iter().any(|value| value == group) {
            continue;
        }
        roles
            .entry(slug.as_str())
            .and_modify(|best| {
                if team_role_rank(role) > team_role_rank(best.1) {
                    *best = (group.as_str(), role.as_str());
                }
            })
            .or_insert((group.as_str(), role.as_str()));
    }
    roles
}

/// A mapped group grants at least `target`: write only when the user has no membership or
/// a lower role. A role raised by hand stays; one lowered below the mapping comes back.
fn team_sync_needs_write(current: Option<&str>, target: &str) -> bool {
    current.is_none_or(|current| team_role_rank(current) < team_role_rank(target))
}

/// Additive OIDC group -> access-team membership sync. Never removes a membership and
/// never lowers a role; a request whose memberships already satisfy the mapping writes
/// nothing.
async fn sync_oidc_teams(
    state: &AppState,
    user: &orbit_store::User,
    groups: &[String],
) -> Result<(), ApiError> {
    let (user_id, org_id) = (user.id, user.org_id);
    if !state
        .license_status()
        .has_feature(orbit_security::FEATURE_TEAMS)
    {
        return Ok(());
    }
    let Some(oidc) = state.auth.oidc.as_ref() else {
        return Ok(());
    };
    let mapped = mapped_team_roles(&oidc.team_groups, groups);
    if mapped.is_empty() {
        return Ok(());
    }
    let slugs: Vec<&str> = mapped.keys().copied().collect();
    let teams = state
        .store
        .teams_by_slug_with_role(org_id, user_id, &slugs)
        .await?;
    for (team_slug, (group, team_role)) in mapped {
        let known = teams.iter().find(|(_, slug, _)| slug == team_slug);
        let team_id = match known {
            Some((team_id, _, _)) => *team_id,
            None if oidc.auto_create_teams && orbit_domain::is_valid_slug(team_slug) => match state
                .store
                .create_access_team(org_id, group, team_slug, None)
                .await
            {
                Ok(team) => {
                    tracing::info!(%group, team = %team_slug, "created access team from OIDC group");
                    record_sign_in_change(
                        state,
                        user,
                        "access_team.created",
                        ("team", team.id),
                        serde_json::json!({ "name": team.name, "slug": team.slug, "group": group }),
                    )
                    .await;
                    team.id
                }
                Err(error) => {
                    tracing::warn!(%error, %group, team = %team_slug, "could not create OIDC access team");
                    continue;
                }
            },
            None => {
                // Every request gets here, so it is a warning once per team and process.
                static NOTED: std::sync::Mutex<std::collections::BTreeSet<String>> =
                    std::sync::Mutex::new(std::collections::BTreeSet::new());
                if NOTED
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(team_slug.to_string())
                {
                    tracing::warn!(%group, team = %team_slug, "OIDC team mapping references a missing team");
                }
                continue;
            }
        };
        let role_now = known.and_then(|(_, _, role)| role.as_deref());
        if team_sync_needs_write(role_now, team_role) {
            state
                .store
                .upsert_team_member(team_id, user_id, team_role)
                .await?;
            record_sign_in_change(
                state,
                user,
                "access_team.member_changed",
                ("team", team_id),
                serde_json::json!({
                    "userId": user_id, "role": team_role, "previous": role_now, "group": group,
                }),
            )
            .await;
        }
    }
    Ok(())
}

/// Resolve a stored role name to a built-in role or a custom permission set.
async fn resolve_role(
    state: &AppState,
    org_id: uuid::Uuid,
    role_name: &str,
) -> Result<(UserRole, Vec<String>), ApiError> {
    if let Ok(role) = role_name.parse::<UserRole>() {
        return Ok((role, Vec::new()));
    }
    match state
        .store
        .custom_role_permissions(org_id, role_name)
        .await?
    {
        Some(permissions) => Ok((UserRole::Viewer, permissions)),
        None => Err(ApiError::forbidden(format!(
            "user role '{role_name}' no longer exists"
        ))),
    }
}

/// Expose OIDC metadata to the web app without leaking secrets.
pub fn oidc_public_config(state: &AppState) -> serde_json::Value {
    match &state.auth.oidc {
        Some(oidc) => serde_json::json!({
            "mode": "oidc",
            "issuer": oidc.issuer,
            "clientId": oidc.client_id,
            "redirectUri": oidc.redirect_uri,
            "scopes": oidc.scopes,
        }),
        None => serde_json::json!({
            "mode": "dev",
            "devUser": state.auth.dev.email,
            "anonymousAllowed": state.auth.dev.allow_anonymous,
        }),
    }
}

/// Email-based linking to an existing user needs a non-false `email_verified` claim; with
/// `require_verified_email` the claim must be present and true.
fn may_link_by_email(email_verified: Option<bool>, require_verified_email: bool) -> bool {
    match email_verified {
        Some(verified) => verified,
        None => !require_verified_email,
    }
}

/// Role an existing user should be changed to on OIDC login, if any. Only a matched group
/// mapping may change the stored role; unmapped groups, an absent claim or sync being off
/// leave it (including admin-assigned and custom roles) untouched.
fn synced_role(
    current: &str,
    mapped: Option<UserRole>,
    sync_roles: bool,
    has_groups: bool,
) -> Option<UserRole> {
    let mapped = mapped?;
    (sync_roles && has_groups && current != mapped.as_str()).then_some(mapped)
}

/// Records that role sync kept the last active owner's role: a warning the first time
/// for a user in this process, a debug line after that, since every request of that
/// owner gets here.
fn note_kept_owner(user_id: uuid::Uuid, to: UserRole) {
    if first_kept_owner_notice(user_id) {
        tracing::warn!(
            %user_id,
            to = %to.as_str(),
            "kept the OIDC user's owner role: the organization needs an active owner"
        );
    } else {
        tracing::debug!(%user_id, to = %to.as_str(), "kept the OIDC user's owner role");
    }
}

fn first_kept_owner_notice(user_id: uuid::Uuid) -> bool {
    static NOTED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<uuid::Uuid>>> =
        std::sync::OnceLock::new();
    NOTED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(user_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_owner_is_warned_about_once_per_user() {
        let (first, second) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
        assert!(first_kept_owner_notice(first));
        assert!(!first_kept_owner_notice(first));
        assert!(first_kept_owner_notice(second));
    }

    #[test]
    fn team_sync_takes_the_highest_role_in_any_order() {
        let mapping = |pairs: &[(&str, &str, &str)]| -> Vec<(String, String, String)> {
            pairs
                .iter()
                .map(|(g, t, r)| (g.to_string(), t.to_string(), r.to_string()))
                .collect()
        };
        let groups = vec!["admins".to_string(), "devs".to_string()];
        for team_groups in [
            mapping(&[("admins", "core", "lead"), ("devs", "core", "member")]),
            mapping(&[("devs", "core", "member"), ("admins", "core", "lead")]),
        ] {
            let roles = mapped_team_roles(&team_groups, &groups);
            assert_eq!(roles.get("core"), Some(&("admins", "lead")));
        }
        let team_groups = mapping(&[("ops", "core", "lead"), ("devs", "web", "viewer")]);
        let roles = mapped_team_roles(&team_groups, &groups);
        assert_eq!(roles.len(), 1);
        assert_eq!(roles.get("web"), Some(&("devs", "viewer")));
    }

    #[test]
    fn team_sync_writes_only_to_add_or_raise() {
        assert!(team_sync_needs_write(None, "member"));
        assert!(team_sync_needs_write(Some("viewer"), "member"));
        // Unchanged claims: no write on every request.
        assert!(!team_sync_needs_write(Some("member"), "member"));
        // A lead promoted by hand keeps the role.
        assert!(!team_sync_needs_write(Some("lead"), "member"));
    }

    #[test]
    fn email_linking_needs_a_non_false_verified_claim() {
        assert!(may_link_by_email(Some(true), false));
        assert!(may_link_by_email(Some(true), true));
        assert!(!may_link_by_email(Some(false), false));
        assert!(!may_link_by_email(Some(false), true));
        assert!(may_link_by_email(None, false));
        assert!(!may_link_by_email(None, true));
    }

    #[test]
    fn unmapped_groups_keep_existing_role() {
        assert_eq!(synced_role("operator", None, true, true), None);
        assert_eq!(synced_role("custom-role", None, true, true), None);
    }

    #[test]
    fn mapped_group_changes_role_up_and_down() {
        assert_eq!(
            synced_role("viewer", Some(UserRole::Admin), true, true),
            Some(UserRole::Admin)
        );
        assert_eq!(
            synced_role("admin", Some(UserRole::Viewer), true, true),
            Some(UserRole::Viewer)
        );
        assert_eq!(
            synced_role("custom-role", Some(UserRole::Operator), true, true),
            Some(UserRole::Operator)
        );
    }

    #[test]
    fn matching_role_is_not_rewritten() {
        assert_eq!(
            synced_role("admin", Some(UserRole::Admin), true, true),
            None
        );
    }

    #[test]
    fn no_groups_or_sync_off_changes_nothing() {
        assert_eq!(
            synced_role("viewer", Some(UserRole::Admin), true, false),
            None
        );
        assert_eq!(
            synced_role("viewer", Some(UserRole::Admin), false, true),
            None
        );
    }
}
