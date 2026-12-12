//! Safe projection of a resolved dispatch. Keep credentials, prompts, arbitrary
//! configuration maps and rule text out of these types.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DispatchManifest {
    pub agent_version_id: Uuid,
    pub subagents: Vec<SubagentVersion>,
    pub model: Option<ModelIdentity>,
    pub skills: Vec<SkillIdentity>,
    pub policy_ids: Vec<Uuid>,
    pub policy_sha256: String,
    pub autonomy_level: u8,
    pub approval_mode: orbit_domain::ApprovalMode,
    pub worker_profile_id: Option<Uuid>,
    pub worker_version: Option<String>,
    pub harness: String,
    pub harness_version: Option<String>,
    pub image_digest: Option<String>,
    pub direct_github_cli: bool,
    pub direct_gitlab_cli: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillIdentity {
    pub id: Uuid,
    pub version: i32,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubagentVersion {
    pub agent_id: Uuid,
    pub version_id: Uuid,
    pub model: Option<ModelIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelIdentity {
    pub provider_id: Option<Uuid>,
    pub model: Option<String>,
}
