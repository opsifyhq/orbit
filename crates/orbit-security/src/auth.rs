use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_domain::{OrganizationId, UserId, UserRole};

use crate::{Permission, SecurityError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// Self-hosted development: a seeded org/user, optional anonymous access.
    Dev,
    /// OIDC bearer tokens validated against the provider's JWKS.
    Oidc,
}

impl AuthMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Oidc => "oidc",
        }
    }
}

#[derive(Clone)]
pub struct DevAuthConfig {
    pub email: String,
    pub display_name: String,
    pub role: UserRole,
    pub allow_anonymous: bool,
    /// Convenience bearer token accepted in dev mode (`orbit-dev-token` by default).
    pub dev_token: String,
}

impl std::fmt::Debug for DevAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevAuthConfig")
            .field("email", &self.email)
            .field("display_name", &self.display_name)
            .field("role", &self.role)
            .field("allow_anonymous", &self.allow_anonymous)
            .field("dev_token", &"[redacted]")
            .finish()
    }
}

impl Default for DevAuthConfig {
    fn default() -> Self {
        Self {
            email: "dev@orbit.local".into(),
            display_name: "ORBIT Developer".into(),
            role: UserRole::Owner,
            allow_anonymous: true,
            dev_token: "orbit-dev-token".into(),
        }
    }
}

#[derive(Clone)]
pub struct OidcConfig {
    pub issuer: String,
    pub audience: String,
    pub jwks_url: String,
    /// OAuth/OIDC client id used by the web app. Defaults to the audience.
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    pub scopes: Vec<String>,
    pub auto_provision: bool,
    pub default_role: UserRole,
    /// Claim that carries IdP groups/roles (default `groups`).
    pub role_claim: String,
    /// Claim used as the unique OIDC identity/email (default `email`). Set to `name`
    /// when multiple IdP accounts share an email address.
    pub email_claim: String,
    /// Claim values mapped to ORBIT roles. Order is irrelevant; the most privileged
    /// matching role wins.
    pub group_roles: Vec<(String, UserRole)>,
    /// IdP group -> (access team slug, team role).
    pub team_groups: Vec<(String, String, String)>,
    /// Create access teams for mapped groups when the team slug does not exist.
    pub auto_create_teams: bool,
    /// Deny users whose IdP groups do not match any configured role/team mapping.
    pub require_mapped_group: bool,
    /// Re-evaluate the stored role on login, only when a group mapping matches. Without this,
    /// the mapped role is only used at auto-provisioning.
    pub sync_roles: bool,
    /// Only link an incoming identity to an existing (e.g. invited) user by email when the
    /// token carries `email_verified: true`. A missing claim then also blocks linking.
    /// An explicit `email_verified: false` always blocks linking, regardless of this flag.
    pub require_verified_email: bool,
    pub clock_skew_seconds: u64,
}

impl std::fmt::Debug for OidcConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcConfig")
            .field("issuer", &self.issuer)
            .field("audience", &self.audience)
            .field("jwks_url", &self.jwks_url)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[redacted]"),
            )
            .field("redirect_uri", &self.redirect_uri)
            .field("scopes", &self.scopes)
            .field("auto_provision", &self.auto_provision)
            .field("default_role", &self.default_role)
            .field("role_claim", &self.role_claim)
            .field("email_claim", &self.email_claim)
            .field("group_roles", &self.group_roles)
            .field("team_groups", &self.team_groups)
            .field("auto_create_teams", &self.auto_create_teams)
            .field("require_mapped_group", &self.require_mapped_group)
            .field("sync_roles", &self.sync_roles)
            .field("require_verified_email", &self.require_verified_email)
            .field("clock_skew_seconds", &self.clock_skew_seconds)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub mode: AuthMode,
    pub dev: DevAuthConfig,
    pub oidc: Option<OidcConfig>,
    pub allow_api_tokens: bool,
}

impl AuthConfig {
    /// Build from environment. Fails closed: OIDC mode without issuer/JWKS is an error.
    pub fn from_env() -> Result<Self, SecurityError> {
        let mode = match std::env::var("ORBIT_AUTH_MODE")
            .unwrap_or_else(|_| "dev".into())
            .as_str()
        {
            "dev" => AuthMode::Dev,
            "oidc" => AuthMode::Oidc,
            other => {
                return Err(SecurityError::Config(format!(
                    "unsupported ORBIT_AUTH_MODE: {other}"
                )))
            }
        };

        let dev = DevAuthConfig {
            email: env_or("ORBIT_DEV_USER_EMAIL", "dev@orbit.local"),
            display_name: env_or("ORBIT_DEV_USER_NAME", "ORBIT Developer"),
            role: UserRole::from_str(&env_or("ORBIT_DEV_USER_ROLE", "owner"))
                .map_err(SecurityError::Config)?,
            allow_anonymous: env_bool("ORBIT_DEV_AUTH_ALLOW_ANONYMOUS", true)?,
            dev_token: env_or("ORBIT_DEV_TOKEN", "orbit-dev-token"),
        };

        let oidc = match mode {
            AuthMode::Dev => None,
            AuthMode::Oidc => {
                let issuer = std::env::var("ORBIT_OIDC_ISSUER").map_err(|_| {
                    SecurityError::Config("ORBIT_OIDC_ISSUER is required in oidc mode".into())
                })?;
                let audience = std::env::var("ORBIT_OIDC_AUDIENCE").map_err(|_| {
                    SecurityError::Config("ORBIT_OIDC_AUDIENCE is required in oidc mode".into())
                })?;
                let jwks_url = std::env::var("ORBIT_OIDC_JWKS_URL").map_err(|_| {
                    SecurityError::Config("ORBIT_OIDC_JWKS_URL is required in oidc mode".into())
                })?;
                let client_id = env_or("ORBIT_OIDC_CLIENT_ID", &audience);
                let redirect_uri = env_or(
                    "ORBIT_OIDC_REDIRECT_URI",
                    "http://localhost:3000/auth/callback",
                );
                Some(OidcConfig {
                    issuer,
                    audience,
                    jwks_url,
                    client_id,
                    client_secret: std::env::var("ORBIT_OIDC_CLIENT_SECRET")
                        .ok()
                        .filter(|value| !value.trim().is_empty()),
                    redirect_uri,
                    scopes: env_or("ORBIT_OIDC_SCOPES", "openid profile email")
                        .split_whitespace()
                        .map(str::to_string)
                        .collect(),
                    auto_provision: env_bool("ORBIT_OIDC_AUTO_PROVISION", true)?,
                    default_role: UserRole::from_str(&env_or("ORBIT_OIDC_DEFAULT_ROLE", "viewer"))
                        .map_err(SecurityError::Config)?,
                    role_claim: env_or("ORBIT_OIDC_ROLE_CLAIM", "groups"),
                    email_claim: env_or("ORBIT_OIDC_EMAIL_CLAIM", "email"),
                    group_roles: parse_group_roles(&env_or("ORBIT_OIDC_GROUP_ROLES", ""))?,
                    team_groups: parse_team_groups(&env_or("ORBIT_OIDC_TEAM_GROUPS", ""))?,
                    auto_create_teams: env_bool("ORBIT_OIDC_AUTO_CREATE_TEAMS", false)?,
                    require_mapped_group: env_bool("ORBIT_OIDC_REQUIRE_MAPPED_GROUP", false)?,
                    sync_roles: env_bool("ORBIT_OIDC_SYNC_ROLES", false)?,
                    require_verified_email: env_bool(
                        "ORBIT_OIDC_REQUIRE_VERIFIED_EMAIL",
                        DEFAULT_REQUIRE_VERIFIED_EMAIL,
                    )?,
                    clock_skew_seconds: env_or("ORBIT_OIDC_CLOCK_SKEW_SECONDS", "60")
                        .parse()
                        .unwrap_or(60),
                })
            }
        };

        Ok(Self {
            mode,
            dev,
            oidc,
            allow_api_tokens: env_bool("ORBIT_ALLOW_API_TOKENS", true)?,
        })
    }
}

/// Extract claim values from a string or array claim.
fn claim_values(value: Option<&serde_json::Value>) -> Vec<String> {
    match value {
        Some(serde_json::Value::String(value)) => vec![value.clone()],
        Some(serde_json::Value::Array(values)) => values
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Pick the most privileged role whose mapped group is present.
pub fn highest_mapped_role(groups: &[String], mapping: &[(String, UserRole)]) -> Option<UserRole> {
    fn rank(role: UserRole) -> u8 {
        match role {
            UserRole::Owner => 4,
            UserRole::Admin => 3,
            UserRole::Operator => 2,
            UserRole::Viewer => 1,
        }
    }
    mapping
        .iter()
        .filter(|(group, _)| groups.iter().any(|value| value == group))
        .map(|(_, role)| *role)
        .max_by_key(|role| rank(*role))
}

/// Parse `group=role,group2=admin` (or a JSON object) into role mappings.
fn parse_group_roles(value: &str) -> Result<Vec<(String, UserRole)>, SecurityError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.starts_with('{') {
        let map: std::collections::BTreeMap<String, String> = serde_json::from_str(value)
            .map_err(|error| SecurityError::Config(format!("ORBIT_OIDC_GROUP_ROLES: {error}")))?;
        return map
            .into_iter()
            .map(|(group, role)| {
                let parsed = UserRole::from_str(&role).map_err(|error| {
                    SecurityError::Config(format!(
                        "ORBIT_OIDC_GROUP_ROLES: invalid role for '{group}': {error}"
                    ))
                })?;
                Ok((group, parsed))
            })
            .collect();
    }
    value
        .split(',')
        .filter(|pair| !pair.trim().is_empty())
        .map(|pair| {
            let (group, role) = pair.split_once('=').ok_or_else(|| {
                SecurityError::Config(
                    "ORBIT_OIDC_GROUP_ROLES must be 'group=role,group=role'".into(),
                )
            })?;
            let role = UserRole::from_str(role.trim()).map_err(|error| {
                SecurityError::Config(format!(
                    "ORBIT_OIDC_GROUP_ROLES: invalid role for '{}': {error}",
                    group.trim()
                ))
            })?;
            Ok((group.trim().to_string(), role))
        })
        .collect()
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

/// Default for `ORBIT_OIDC_REQUIRE_VERIFIED_EMAIL`: email-based linking to an existing
/// user needs `email_verified: true` unless an operator turns this off (#325).
pub const DEFAULT_REQUIRE_VERIFIED_EMAIL: bool = true;

/// A boolean setting from the environment, read by `parse_env_bool`.
pub fn env_bool(key: &str, default: bool) -> Result<bool, SecurityError> {
    parse_env_bool(key, std::env::var(key).ok().as_deref(), default)
}

/// A boolean setting in any case (`true`/`false`, `1`/`0`, `yes`/`no`, `on`/`off`); unset
/// keeps the default. Anything else stops startup, as an unknown auth mode does: read as
/// `false`, a value such as `True` switched verified-email checking off. A blank value is
/// refused too: older releases read it as `false`, so keeping the default would turn
/// `ORBIT_DEV_AUTH_ALLOW_ANONYMOUS=` into anonymous access and `ORBIT_ALLOW_API_TOKENS=`
/// back into accepting API tokens.
pub(crate) fn parse_env_bool(
    key: &str,
    value: Option<&str>,
    default: bool,
) -> Result<bool, SecurityError> {
    let Some(value) = value.map(str::trim) else {
        return Ok(default);
    };
    if value.is_empty() {
        return Err(SecurityError::Config(format!(
            "{key} is set but empty; set it to true or false, or unset it for the default"
        )));
    }
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(SecurityError::Config(format!(
            "{key} must be true or false (also 1/0, yes/no, on/off)"
        ))),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    Dev,
    Oidc,
    ApiToken,
    Anonymous,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthContext {
    pub user_id: UserId,
    pub org_id: OrganizationId,
    pub email: String,
    pub display_name: String,
    pub role: UserRole,
    pub method: AuthMethod,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_id: Option<Uuid>,
}

impl AuthContext {
    pub fn can(&self, permission: Permission) -> bool {
        if self.scopes.is_empty() {
            return Permission::allows(self.role, permission);
        }
        let scopes: BTreeSet<&str> = self.scopes.iter().map(String::as_str).collect();
        scopes.contains(permission.as_str()) || scopes.contains("*")
    }

    /// Effective permissions: explicit token/role scopes when present, otherwise the
    /// built-in role's permission set.
    pub fn permissions(&self) -> Vec<String> {
        if self.scopes.is_empty() {
            Permission::all_for(self.role)
                .into_iter()
                .map(str::to_string)
                .collect()
        } else {
            self.scopes.clone()
        }
    }

    pub fn require(&self, permission: Permission) -> Result<(), SecurityError> {
        if self.can(permission) {
            Ok(())
        } else {
            Err(SecurityError::Forbidden(format!(
                "missing permission {}",
                permission.as_str()
            )))
        }
    }
}

/// Claims extracted from a validated OIDC access token / ID token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OidcIdentity {
    pub subject: String,
    pub issuer: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    /// The `email_verified` claim when the token carries one. `None` when it is absent, or
    /// `true` while [`Self::email`] is not the address in the `email` claim.
    #[serde(default)]
    pub email_verified: Option<bool>,
    /// Values of the configured role claim (groups/roles).
    #[serde(default)]
    pub groups: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawClaims {
    sub: String,
    iss: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    preferred_username: Option<String>,
    #[serde(default)]
    email_verified: Option<serde_json::Value>,
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, serde_json::Value>,
}

/// Parse `email_verified`. Some IdPs send the string `"true"`/`"false"`; anything else
/// (absent, null, unrecognised) counts as not asserted.
fn parse_email_verified(value: Option<&serde_json::Value>) -> Option<bool> {
    match value? {
        serde_json::Value::Bool(flag) => Some(*flag),
        serde_json::Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// JWKS cache state.
#[derive(Default)]
struct JwksCache {
    set: Option<JwkSet>,
    fetched: Option<Instant>,
    /// Last time a fetch was started, successful or not.
    last_attempt: Option<Instant>,
}

/// Where the signing keys come from: the key set at the provider's JWKS address.
struct KeySource {
    url: String,
    client: reqwest::Client,
    /// Never held across a fetch.
    cache: Arc<tokio::sync::Mutex<JwksCache>>,
    /// Held during a fetch, so requests that have to wait for one share it.
    refresh: Arc<tokio::sync::Mutex<()>>,
    /// How long a fetched key set is considered fresh.
    ttl: Duration,
    /// Minimum time between two fetches, whatever the reason (expiry, unknown `kid`,
    /// previous failure), so unauthenticated bad tokens cannot drive traffic to the IdP.
    min_refresh: Duration,
}

const JWKS_TTL: Duration = Duration::from_secs(600);
const JWKS_MIN_REFRESH: Duration = Duration::from_secs(30);

/// Validates OIDC JWTs. The JWKS is cached for [`JWKS_TTL`]; an unknown `kid` or an expired
/// cache triggers at most one refresh per [`JWKS_MIN_REFRESH`], and a failed refresh keeps
/// serving the cached keys. A request whose key is in an expired cache does not wait for the
/// refresh, as long as the cache was in use during the last two TTLs.
pub struct JwtValidator {
    issuer: String,
    audience: String,
    role_claim: String,
    email_claim: String,
    clock_skew: u64,
    keys: KeySource,
}

const ALLOWED_ALGORITHMS: [Algorithm; 6] = [
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::PS256,
];

impl JwtValidator {
    pub fn new(config: &OidcConfig) -> Result<Self, SecurityError> {
        Self::with_jwks_timing(config, JWKS_TTL, JWKS_MIN_REFRESH)
    }

    /// Like [`JwtValidator::new`] with explicit JWKS cache timing.
    pub fn with_jwks_timing(
        config: &OidcConfig,
        ttl: Duration,
        min_refresh: Duration,
    ) -> Result<Self, SecurityError> {
        let client = crate::http::client_with_custom_ca(Duration::from_secs(10));
        Ok(Self {
            issuer: config.issuer.clone(),
            audience: config.audience.clone(),
            role_claim: config.role_claim.clone(),
            email_claim: config.email_claim.clone(),
            clock_skew: config.clock_skew_seconds,
            keys: KeySource {
                url: config.jwks_url.clone(),
                client,
                cache: Arc::default(),
                refresh: Arc::default(),
                ttl,
                min_refresh,
            },
        })
    }

    pub async fn validate(&self, token: &str) -> Result<OidcIdentity, SecurityError> {
        let header = decode_header(token).map_err(|_| SecurityError::Unauthorized)?;
        if !ALLOWED_ALGORITHMS.contains(&header.alg) {
            return Err(SecurityError::Unauthorized);
        }
        let key = self.resolve_key(&header).await?;

        let mut validation = Validation::new(header.alg);
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.set_audience(&[self.audience.as_str()]);
        validation.leeway = self.clock_skew;
        validation.validate_exp = true;
        validation.validate_nbf = true;
        // The library checks an `aud` that is there and passes a token without one.
        validation.set_required_spec_claims(&["exp", "iss", "aud"]);

        let data = decode::<RawClaims>(token, &key, &validation)
            .map_err(|_| SecurityError::Unauthorized)?;
        let claims = data.claims;
        let groups = claim_values(claims.extra.get(&self.role_claim));
        let email = match self.email_claim.as_str() {
            "email" => claims.email.clone(),
            "sub" => Some(claims.sub.clone()),
            "name" => claims.name.clone(),
            "preferred_username" => claims.preferred_username.clone(),
            other => claim_values(claims.extra.get(other)).into_iter().next(),
        }
        .or_else(|| claims.email.clone());
        // `email_verified: true` vouches for the `email` claim, not for the value of another
        // claim, which people may be able to choose themselves.
        let same_address = email.as_deref().map(str::to_lowercase)
            == claims.email.as_deref().map(str::to_lowercase);
        let email_verified = parse_email_verified(claims.email_verified.as_ref())
            .filter(|verified| !verified || same_address);
        Ok(OidcIdentity {
            subject: claims.sub,
            issuer: claims.iss,
            email,
            name: claims.name.or(claims.preferred_username),
            email_verified,
            groups,
        })
    }

    async fn resolve_key(
        &self,
        header: &jsonwebtoken::Header,
    ) -> Result<DecodingKey, SecurityError> {
        let KeySource {
            url,
            client,
            cache,
            refresh,
            ttl,
            min_refresh,
        } = &self.keys;
        let kid = header.kid.clone().ok_or(SecurityError::Unauthorized)?;
        let lookup = |cache: &JwksCache| {
            cache
                .set
                .as_ref()
                .and_then(|set| set.find(&kid))
                .and_then(|jwk| DecodingKey::from_jwk(jwk).ok())
        };
        let is_fresh = |cache: &JwksCache| cache.fetched.is_some_and(|at| at.elapsed() < *ttl);
        // Expired cache or unknown `kid`: refresh, but never more often than
        // `min_refresh`, so a stream of bad tokens is not a stream of IdP requests.
        let may_refresh = |cache: &JwksCache| {
            cache
                .last_attempt
                .is_none_or(|at| at.elapsed() >= *min_refresh)
        };
        {
            let mut guard = cache.lock().await;
            // After a longer silence the key set can be out of date: wait for a new one.
            let in_use = guard.last_attempt.is_some_and(|at| at.elapsed() < *ttl * 2);
            if let Some(key) = lookup(&guard).filter(|_| is_fresh(&guard) || in_use) {
                if !is_fresh(&guard) && may_refresh(&guard) {
                    if let Ok(turn) = refresh.clone().try_lock_owned() {
                        guard.last_attempt = Some(Instant::now());
                        let (url, client, cache) = (url.clone(), client.clone(), cache.clone());
                        tokio::spawn(async move {
                            let _turn = turn;
                            refresh_jwks(&client, &url, &cache).await;
                        });
                    }
                }
                return Ok(key);
            }
        }
        let _turn = refresh.lock().await;
        let mut guard = cache.lock().await;
        let known = is_fresh(&guard) && lookup(&guard).is_some();
        if !known && may_refresh(&guard) {
            guard.last_attempt = Some(Instant::now());
            drop(guard);
            refresh_jwks(client, url, cache).await;
            guard = cache.lock().await;
        }
        // Also covers a failed refresh: keep serving whatever copy is cached.
        match lookup(&guard) {
            Some(key) => Ok(key),
            None if guard.set.is_none() => Err(SecurityError::Unavailable(
                "JWKS endpoint unreachable".into(),
            )),
            None => Err(SecurityError::Unauthorized),
        }
    }
}

async fn refresh_jwks(client: &reqwest::Client, url: &str, cache: &tokio::sync::Mutex<JwksCache>) {
    let fetched: Result<JwkSet, reqwest::Error> = async {
        let response = client.get(url).send().await?.error_for_status()?;
        response.json().await
    }
    .await;
    match fetched {
        Ok(set) => {
            let mut cache = cache.lock().await;
            cache.set = Some(set);
            cache.fetched = Some(Instant::now());
        }
        Err(_) => tracing::warn!("JWKS refresh failed; serving cached keys if any"),
    }
}

/// Hash an API token for storage/lookup. Tokens are high-entropy; SHA-256 is sufficient.
pub fn hash_api_token(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// Generate `(plaintext, hash)`. The plaintext is shown to the user exactly once.
pub fn generate_api_token() -> (String, String) {
    generate_token("orbit_sk_")
}

fn generate_token(kind: &str) -> (String, String) {
    use base64::Engine;
    use rand_core::RngCore;
    let mut bytes = [0u8; 32];
    rand_core::OsRng.fill_bytes(&mut bytes);
    let token = format!(
        "{kind}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    );
    let hash = hash_api_token(&token);
    (token, hash)
}

/// One-time token material returned on creation.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedApiToken {
    pub token: String,
    pub hash: String,
    pub prefix: String,
}

/// Shows the prefix and hash, never the token.
impl std::fmt::Debug for IssuedApiToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedApiToken")
            .field("token", &"[redacted]")
            .field("hash", &self.hash)
            .field("prefix", &self.prefix)
            .finish()
    }
}

pub fn issue_api_token() -> IssuedApiToken {
    issued(generate_api_token())
}

/// Worker tokens are separate from user API tokens so the API can reject them on
/// control-plane routes and accept them only on the worker surface.
pub fn issue_worker_token() -> IssuedApiToken {
    issued(generate_token("orbit_wk_"))
}

fn issued((token, hash): (String, String)) -> IssuedApiToken {
    let prefix = token.chars().take(16).collect();
    IssuedApiToken {
        token,
        hash,
        prefix,
    }
}

/// Extract a bearer token from an Authorization header value.
pub fn bearer_token(header: Option<&str>) -> Option<&str> {
    let value = header?.trim();
    let (scheme, token) = value.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() {
        Some(token.trim())
    } else {
        None
    }
}

/// Parse `group=team-slug:role,group2=platform:member` or JSON
/// `{"group":"team-slug:role"}`. Roles are lead/member/viewer.
fn parse_team_groups(value: &str) -> Result<Vec<(String, String, String)>, SecurityError> {
    fn parse_one(group: &str, value: &str) -> Result<(String, String, String), SecurityError> {
        let (team, role) = value.split_once(':').ok_or_else(|| {
            SecurityError::Config(format!(
                "ORBIT_OIDC_TEAM_GROUPS: expected team-slug:role for '{group}'"
            ))
        })?;
        let team = team.trim();
        let role = role.trim();
        if team.is_empty() || !matches!(role, "lead" | "member" | "viewer") {
            return Err(SecurityError::Config(format!(
                "ORBIT_OIDC_TEAM_GROUPS: invalid mapping for '{group}'"
            )));
        }
        Ok((group.trim().to_string(), team.to_string(), role.to_string()))
    }
    let value = value.trim();
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.starts_with('{') {
        let map: std::collections::BTreeMap<String, String> = serde_json::from_str(value)
            .map_err(|error| SecurityError::Config(format!("ORBIT_OIDC_TEAM_GROUPS: {error}")))?;
        return map
            .iter()
            .map(|(group, value)| parse_one(group, value))
            .collect();
    }
    value
        .split(',')
        .filter(|pair| !pair.trim().is_empty())
        .map(|pair| {
            let (group, value) = pair.split_once('=').ok_or_else(|| {
                SecurityError::Config(
                    "ORBIT_OIDC_TEAM_GROUPS must be 'group=team-slug:role'".into(),
                )
            })?;
            parse_one(group, value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Debug output of a newly issued token shows its prefix, never the token.
    #[test]
    fn issued_token_debug_redacts_the_token() {
        for issued in [issue_api_token(), issue_worker_token()] {
            let rendered = format!("{issued:?}");
            assert!(!rendered.contains(&issued.token), "{rendered}");
            assert!(rendered.contains(&issued.prefix), "{rendered}");
        }
    }

    /// Debug output of the auth configuration never carries the dev token or the OIDC
    /// client secret.
    #[test]
    fn auth_config_debug_redacts_secrets() {
        let dev = DevAuthConfig {
            dev_token: "dev-token-value".into(),
            ..Default::default()
        };
        let rendered = format!("{dev:?}");
        assert!(!rendered.contains("dev-token-value"), "{rendered}");
        assert!(rendered.contains("dev@orbit.local"), "{rendered}");
        let oidc = OidcConfig {
            issuer: "https://idp.example.test".into(),
            audience: "orbit".into(),
            jwks_url: "https://idp.example.test/jwks".into(),
            client_id: "orbit".into(),
            client_secret: Some("client-secret-value".into()),
            redirect_uri: String::new(),
            scopes: Vec::new(),
            auto_provision: true,
            default_role: UserRole::Viewer,
            role_claim: "groups".into(),
            email_claim: "email".into(),
            group_roles: Vec::new(),
            team_groups: Vec::new(),
            auto_create_teams: false,
            require_mapped_group: false,
            sync_roles: false,
            require_verified_email: true,
            clock_skew_seconds: 60,
        };
        let rendered = format!("{oidc:?}");
        assert!(!rendered.contains("client-secret-value"), "{rendered}");
        assert!(rendered.contains("https://idp.example.test"), "{rendered}");
    }

    /// Booleans read the same in any case: `True` must not switch verified-email checking
    /// off. Unset keeps the default. A blank value is refused like any other value that is
    /// not a boolean: releases before read `ORBIT_DEV_AUTH_ALLOW_ANONYMOUS=` as `false`,
    /// and keeping the default (`true`) would have allowed anonymous access.
    #[test]
    fn env_booleans_ignore_case_and_refuse_other_values() {
        for value in ["1", "true", "True", "TRUE", "yes", "Yes", "on", " true "] {
            assert!(parse_env_bool("K", Some(value), false).unwrap(), "{value}");
        }
        for value in ["0", "false", "False", "NO", "off"] {
            assert!(!parse_env_bool("K", Some(value), true).unwrap(), "{value}");
        }
        assert!(parse_env_bool("K", None, true).unwrap());
        for value in ["", " "] {
            let error = parse_env_bool("ORBIT_DEV_AUTH_ALLOW_ANONYMOUS", Some(value), true)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("ORBIT_DEV_AUTH_ALLOW_ANONYMOUS is set but empty"),
                "{error}"
            );
        }
        for value in ["maybe", "ture", "enabled"] {
            let error = parse_env_bool("ORBIT_X", Some(value), true).unwrap_err();
            assert!(error.to_string().contains("ORBIT_X must be true or false"));
        }
    }

    #[test]
    fn hashes_and_verifies_tokens() {
        let (token, hash) = generate_api_token();
        assert!(token.starts_with("orbit_sk_"));
        assert_eq!(hash, hash_api_token(&token));
        assert_ne!(hash, hash_api_token("other"));
    }

    #[test]
    fn parses_email_verified_claim() {
        use serde_json::json;
        assert_eq!(parse_email_verified(None), None);
        assert_eq!(parse_email_verified(Some(&json!(true))), Some(true));
        assert_eq!(parse_email_verified(Some(&json!(false))), Some(false));
        assert_eq!(parse_email_verified(Some(&json!("False"))), Some(false));
        assert_eq!(parse_email_verified(Some(&json!("true"))), Some(true));
        assert_eq!(parse_email_verified(Some(&json!("maybe"))), None);
        assert_eq!(parse_email_verified(Some(&json!(null))), None);
    }

    #[test]
    fn parses_bearer_header() {
        assert_eq!(bearer_token(Some("Bearer abc")), Some("abc"));
        assert_eq!(bearer_token(Some("bearer abc")), Some("abc"));
        assert_eq!(bearer_token(Some("Basic abc")), None);
        assert_eq!(bearer_token(None), None);
    }

    #[test]
    fn parses_team_group_mappings() {
        let mappings = parse_team_groups("platform=platform:member, leads=platform:lead").unwrap();
        assert_eq!(mappings.len(), 2);
        assert_eq!(mappings[1].0, "leads");
        assert_eq!(mappings[1].1, "platform");
        assert_eq!(mappings[1].2, "lead");
        assert!(parse_team_groups("platform=platform:owner").is_err());
        assert!(parse_team_groups("platform:member").is_err());
        assert!(parse_team_groups("").unwrap().is_empty());
    }

    #[test]
    fn parses_group_role_mappings() {
        let mappings = parse_group_roles("orbit-admins=admin, orbit-operators=operator").unwrap();
        assert_eq!(
            mappings,
            vec![
                ("orbit-admins".to_string(), UserRole::Admin),
                ("orbit-operators".to_string(), UserRole::Operator),
            ]
        );
        let json = parse_group_roles(r#"{"orbit-owners":"owner"}"#).unwrap();
        assert_eq!(json, vec![("orbit-owners".to_string(), UserRole::Owner)]);
        assert!(parse_group_roles("missing-role").is_err());
        assert!(parse_group_roles("group=superuser").is_err());
        assert!(parse_group_roles("").unwrap().is_empty());
    }

    #[test]
    fn picks_the_highest_mapped_role() {
        let mapping = vec![
            ("viewers".to_string(), UserRole::Viewer),
            ("operators".to_string(), UserRole::Operator),
            ("admins".to_string(), UserRole::Admin),
        ];
        assert_eq!(
            highest_mapped_role(&["viewers".into(), "admins".into()], &mapping),
            Some(UserRole::Admin)
        );
        assert_eq!(highest_mapped_role(&["unknown".into()], &mapping), None);
        assert_eq!(highest_mapped_role(&[], &mapping), None);
    }

    #[test]
    fn extracts_claim_values() {
        assert_eq!(
            claim_values(Some(&serde_json::json!("orbit-admins"))),
            vec!["orbit-admins".to_string()]
        );
        assert_eq!(
            claim_values(Some(&serde_json::json!(["a", "b"]))),
            vec!["a".to_string(), "b".to_string()]
        );
        assert!(claim_values(Some(&serde_json::json!({"a": 1}))).is_empty());
        assert!(claim_values(None).is_empty());
    }

    /// Minimal JWKS server: counts requests, answers with an empty key set.
    async fn jwks_server(
        status: &'static str,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/jwks", listener.local_addr().unwrap());
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let mut buffer = [0u8; 2048];
                let _ = socket.read(&mut buffer).await;
                let body = r#"{"keys":[]}"#;
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        (url, hits)
    }

    fn oidc_config(jwks_url: &str) -> OidcConfig {
        OidcConfig {
            issuer: "https://idp.test".into(),
            audience: "orbit".into(),
            jwks_url: jwks_url.into(),
            client_id: "orbit".into(),
            client_secret: None,
            redirect_uri: "http://localhost/cb".into(),
            scopes: vec![],
            auto_provision: false,
            default_role: UserRole::Viewer,
            role_claim: "groups".into(),
            email_claim: "email".into(),
            group_roles: vec![],
            team_groups: vec![],
            auto_create_teams: false,
            require_mapped_group: false,
            sync_roles: false,
            require_verified_email: false,
            clock_skew_seconds: 5,
        }
    }

    fn token_with_kid(kid: &str) -> String {
        use base64::Engine;
        let b64 = |text: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text);
        format!(
            "{}.{}.{}",
            b64(&format!(r#"{{"alg":"RS256","typ":"JWT","kid":"{kid}"}}"#)),
            b64("{}"),
            b64("sig")
        )
    }

    #[tokio::test]
    async fn unknown_kid_floods_cause_one_jwks_fetch_per_interval() {
        let (url, hits) = jwks_server("200 OK").await;
        let validator = JwtValidator::with_jwks_timing(
            &oidc_config(&url),
            Duration::from_secs(600),
            Duration::from_secs(60),
        )
        .unwrap();
        for index in 0..100 {
            let result = validator
                .validate(&token_with_kid(&format!("unknown-{index}")))
                .await;
            assert!(matches!(result, Err(SecurityError::Unauthorized)));
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    const JWKS: &str = r#"{"keys":[{"kty":"RSA","kid":"test-key","use":"sig","alg":"RS256","n":"wZglssB_JLvkbi8PoIDwzrIGAcT2iSp3W-qZ0MdVKdmZ7vAl6xZqV7WLBwb9wLGpGPVXo0WqTmeRgWwKeQAQ9WG1VpD0_z5ZAkAWWO68wtz7BItVWTO7B5W-w9oyTIsDw8j6RfI_xxgGkaxvdN09UGVxhOiZWjVhm2ibhJzyV_mpk8PZgqvs3wXf5TwwoOndtkNlkaSh9fc48WUljG68dg1NMXcXa6dHHcpXSA4ru5saqaMWHFvA26tgp_6ClyXUG7yMibXE-pD0QfD66h_mJWmdi57KL6DCp6IF8GXsO0LQ5m1TwOpbD5O6_ohDGUo9h3e3a9zdutgSBzlEyqwhGw","e":"AQAB"}]}"#;
    const SIGNING_KEY: &str = r#"-----BEGIN PRIVATE KEY-----
MIIEvAIBADANBgkqhkiG9w0BAQEFAASCBKYwggSiAgEAAoIBAQDBmCWywH8ku+Ru
Lw+ggPDOsgYBxPaJKndb6pnQx1Up2Znu8CXrFmpXtYsHBv3AsakY9VejRapOZ5GB
bAp5ABD1YbVWkPT/PlkCQBZY7rzC3PsEi1VZM7sHlb7D2jJMiwPDyPpF8j/HGAaR
rG903T1QZXGE6JlaNWGbaJuEnPJX+amTw9mCq+zfBd/lPDCg6d22Q2WRpKH19zjx
ZSWMbrx2DU0xdxdrp0cdyldIDiu7mxqpoxYcW8Dbq2Cn/oKXJdQbvIyJtcT6kPRB
8PrqH+YlaZ2LnsovoMKnogXwZew7QtDmbVPA6lsPk7r+iEMZSj2Hd7dr3N262BIH
OUTKrCEbAgMBAAECggEAAVm3hZrcfYacA31rjVHo8XWCH41er4/uxjg0O3sbJ9AU
nVCVNcxxuyE754rPxqzWl6MlKdvot2RMj7ZlD6QFpO3kucZdbHxkWuTUjb6YmClk
zOAl8m8vHPtD7zzR61ZwP8jin2NJuPCndxOuBrGBEH2squHZKVfEUbULRK5i7bnV
Lh1sJZP1yUc2s2W0ljAufbTx7TDesF38LXNkjiQIwoghkKbqLuFxx9kpyLnzUwdF
X5L4c9vyibQ8xTpKWxM5dd8ict9Kn8VUJM5C73kwfYjbYmy5wFKeHYc8abtg1sem
tO0SebJwxE+7uWjNTJAoVgsxo4vjpomDa1DL2Q3qNQKBgQDpreLMo2EDPvWCIIIq
8S9xMPXjU6JqFKy+v57wdhPt+HObNjyTSKSYItQvy3gCK9RlyETua9ZNu78PyOMm
/830Mpgb6ZB7RWvB+DZrh8iGZIPgENBAQUnBk5DUNgHx6T3CuS5Hel2sxpSPTt6M
w5QZ9+Pk2anp+QXsgbwH1eAE5wKBgQDUFhKN8f3mOa7BqT9N44/b7I9S8SBuQEuS
furh0c0wiro2cUzmnplpeSxN0Cu9T/q+3CKwmr0JrAqpdbR2i4n43nMfhPIlXjCJ
eZDk1bf9QoXYA5CQQBNgMRUNuKQOBHgjCf+jyJprmdGzHoXB48gdSdghTI9seNbu
Rf+eqVWHrQKBgBDO6yNhFRdQrgQgJnzEQG9Z4DXrzCDpP8uwqNQPCjvxxQ8DBbRq
Yzx2NOEDN6ygTnTLxPmJVC7fNE0EXCJv//ZytTI8yKG1Spz3J6Lwb2ILVNkHHJOi
npWH8cDx6Y3nAwRAoa2OhbJpzkHIoIVrg/miNQg/B9PGj8CFTGsb3TM9AoGARKXk
WZezpDqVi0/aEr8OyJPYjHNKGQWssH1uT6vWK9krjwW7a4Z4h8BWC9XO4pcpxW+B
twJPH/tU9CcKQ7jE7w4p21DwBBJpyYXU1Y0r4ckPg60btOVYoDEi7G8Qgw0FSeop
mf0LprqCOuUtTGYLVxeY4qZiYiz2/OchZ1zON30CgYBeHr1aZsYBrUd+Z+yyaiob
//SSH+u0Pd3XNIN/BG8Yw7iL6pNYGSg0rNfMyd3DPv6NIV+6HG8Y1XuUM6wAvsOX
WS9k6Wf6/M0mbsQAfczPYGX0+Ofd1LGL0tl6fNlMOAG0kkzkidGuF/LbTqr6p/1J
4TLveODGZiUyrNOJsKm43Q==
-----END PRIVATE KEY-----"#;

    /// A validator whose key set is [`JWKS`], and whether that set was read.
    async fn validator_with_keys(
        config: impl FnOnce(&mut OidcConfig),
    ) -> (JwtValidator, std::sync::Arc<std::sync::atomic::AtomicBool>) {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/jwks", listener.local_addr().unwrap());
        let served = std::sync::Arc::new(AtomicBool::new(false));
        let flag = served.clone();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            flag.store(true, Ordering::SeqCst);
            let mut buffer = [0u8; 2048];
            let _ = socket.read(&mut buffer).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                JWKS.len(),
                JWKS
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let mut settings = oidc_config(&url);
        config(&mut settings);
        (JwtValidator::new(&settings).unwrap(), served)
    }

    /// `claims` on top of a valid token's, signed with [`SIGNING_KEY`]; `null` leaves one out.
    fn signed_token(claims: serde_json::Value) -> String {
        use jsonwebtoken::{encode, EncodingKey, Header};
        let mut all = serde_json::json!({
            "sub": "user-1",
            "iss": "https://idp.test",
            "aud": "orbit",
            "exp": chrono::Utc::now().timestamp() + 300,
            "email": "user@example.com"
        });
        for (name, value) in claims.as_object().unwrap() {
            all[name] = value.clone();
        }
        all.as_object_mut()
            .unwrap()
            .retain(|_, value| !value.is_null());
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some("test-key".into());
        encode(
            &header,
            &all,
            &EncodingKey::from_rsa_pem(SIGNING_KEY.as_bytes()).unwrap(),
        )
        .unwrap()
    }

    /// jsonwebtoken 10+ requires an explicitly selected crypto provider. Without
    /// `rust_crypto`/`aws_lc_rs`, validation compiles but panics or fails at runtime.
    #[tokio::test]
    async fn a_real_rs256_token_validates() {
        let (validator, served) = validator_with_keys(|_| {}).await;
        let identity = validator
            .validate(&signed_token(serde_json::json!({})))
            .await
            .unwrap();
        assert_eq!(identity.subject, "user-1");
        assert_eq!(identity.email.as_deref(), Some("user@example.com"));
        assert!(served.load(std::sync::atomic::Ordering::SeqCst));
    }

    /// A token that names no audience was not issued for ORBIT, however well it is signed.
    #[tokio::test]
    async fn a_token_for_nobody_or_for_another_client_is_refused() {
        let (validator, _) = validator_with_keys(|_| {}).await;
        for audience in [
            serde_json::Value::Null,
            serde_json::json!("other-client"),
            serde_json::json!([]),
        ] {
            let token = signed_token(serde_json::json!({ "aud": audience }));
            assert!(
                matches!(
                    validator.validate(&token).await,
                    Err(SecurityError::Unauthorized)
                ),
                "audience {audience}"
            );
        }
        let several = signed_token(serde_json::json!({ "aud": ["other-client", "orbit"] }));
        assert!(validator.validate(&several).await.is_ok());
    }

    /// `email_verified` is a statement about the `email` claim. It says nothing about the
    /// value of another claim the operator uses as the identity.
    #[tokio::test]
    async fn email_verified_counts_only_for_the_verified_address() {
        let (validator, _) = validator_with_keys(|config| config.email_claim = "name".into()).await;
        for (name, verified, expected) in [
            (Some("invited@example.com"), true, None),
            (Some("invited@example.com"), false, Some(false)),
            (Some("User@Example.com"), true, Some(true)),
            // Without the configured claim the address is the `email` claim itself.
            (None, true, Some(true)),
        ] {
            let token = signed_token(serde_json::json!({
                "name": name,
                "email_verified": verified,
            }));
            let identity = validator.validate(&token).await.unwrap();
            assert_eq!(
                identity.email_verified, expected,
                "name {name:?}, verified {verified}"
            );
        }
    }

    /// `sub` is a claim of its own, not one of the extra ones.
    #[tokio::test]
    async fn the_subject_can_be_the_address() {
        let (validator, _) = validator_with_keys(|config| config.email_claim = "sub".into()).await;
        let token = signed_token(serde_json::json!({ "sub": "person@example.com" }));
        let identity = validator.validate(&token).await.unwrap();
        assert_eq!(identity.email.as_deref(), Some("person@example.com"));
    }

    /// `nbf` has the leeway of `exp`; a token does not need to have one.
    #[tokio::test]
    async fn a_token_is_refused_before_its_time() {
        let (validator, _) = validator_with_keys(|config| config.clock_skew_seconds = 60).await;
        let at = |seconds: i64| {
            signed_token(serde_json::json!({ "nbf": chrono::Utc::now().timestamp() + seconds }))
        };
        assert!(validator.validate(&at(-10)).await.is_ok());
        assert!(validator.validate(&at(30)).await.is_ok());
        assert!(matches!(
            validator.validate(&at(3600)).await,
            Err(SecurityError::Unauthorized)
        ));
    }

    /// An identity provider that stops answering does not hold up people whose key is
    /// known. A token with an unknown key still waits for the key set.
    #[tokio::test]
    async fn an_expired_key_set_is_refreshed_beside_the_request() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/jwks", listener.local_addr().unwrap());
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let hit = counter.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buffer = [0u8; 2048];
                    let _ = socket.read(&mut buffer).await;
                    if hit > 0 {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                    let body = r#"{"keys":[{"kty":"RSA","kid":"known","alg":"RS256","n":"AQAB","e":"AQAB"}]}"#;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        let ttl = Duration::from_secs(1);
        let validator =
            JwtValidator::with_jwks_timing(&oidc_config(&url), ttl, Duration::from_millis(1))
                .unwrap();
        let header = |kid: &str| decode_header(token_with_kid(kid)).unwrap();
        assert!(validator.resolve_key(&header("known")).await.is_ok());
        tokio::time::sleep(ttl + Duration::from_millis(50)).await;

        for _ in 0..3 {
            let started = Instant::now();
            assert!(validator.resolve_key(&header("known")).await.is_ok());
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "{:?}",
                started.elapsed()
            );
        }
        let started = Instant::now();
        assert!(validator.resolve_key(&header("other")).await.is_err());
        assert!(started.elapsed() > Duration::from_secs(1), "did not wait");
        // The requests with the known key shared one fetch.
        assert!(hits.load(Ordering::SeqCst) <= 3);
    }

    #[tokio::test]
    async fn failing_jwks_endpoint_is_not_hammered() {
        let (url, hits) = jwks_server("500 Internal Server Error").await;
        let validator = JwtValidator::with_jwks_timing(
            &oidc_config(&url),
            Duration::from_secs(600),
            Duration::from_secs(60),
        )
        .unwrap();
        for _ in 0..50 {
            let result = validator.validate(&token_with_kid("k")).await;
            assert!(matches!(result, Err(SecurityError::Unavailable(_))));
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
