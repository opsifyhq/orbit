//! Issuing worker tokens for worker profiles (bootstrap, rotation and launches).

use crate::error::ApiError;
use crate::state::AppState;
use chrono::{DateTime, Duration, Utc};
use orbit_security::issue_worker_token;
use orbit_store::WorkerProfile;
use uuid::Uuid;

/// Worker tokens expire even when nobody remembers to revoke them. The default is long
/// enough for a fixed worker deployment; `ORBIT_WORKER_TOKEN_TTL_DAYS` narrows or widens
/// it within a bounded range.
pub(crate) fn worker_token_expiry() -> DateTime<Utc> {
    let days = std::env::var("ORBIT_WORKER_TOKEN_TTL_DAYS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(90)
        .clamp(1, 3650);
    Utc::now() + Duration::days(days)
}

#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IssuedWorkerToken {
    pub token: String,
    pub token_id: Uuid,
    pub profile_id: Option<Uuid>,
    pub harnesses: Vec<String>,
    pub name: String,
}

pub(crate) async fn issue_profile_token(
    state: &AppState,
    org_id: Uuid,
    profile: &WorkerProfile,
    rotate: bool,
) -> Result<IssuedWorkerToken, ApiError> {
    if rotate {
        state
            .store
            .revoke_profile_worker_tokens(org_id, profile.id)
            .await?;
    }
    let issued = issue_worker_token();
    let record = state
        .store
        .create_worker_token_with_expiry(
            org_id,
            Some(profile.id),
            &format!("profile:{}", profile.name),
            &issued.prefix,
            &issued.hash,
            std::slice::from_ref(&profile.harness_kind),
            Some(worker_token_expiry()),
        )
        .await?;
    Ok(IssuedWorkerToken {
        token: issued.token,
        token_id: record.id,
        profile_id: record.profile_id,
        harnesses: record.harnesses,
        name: record.name,
    })
}
