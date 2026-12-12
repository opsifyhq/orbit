use super::{WorkerExecutionContext, WorkerModel};
use orbit_contracts::{
    manifest::{DispatchManifest, ModelIdentity, SkillIdentity, SubagentVersion},
    ModelSelection,
};
use orbit_store::WorkerProfile;
use sha2::{Digest, Sha256};

fn digest(value: impl serde::Serialize) -> Result<String, serde_json::Error> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&value)?)))
}

pub(super) fn identity(model: &WorkerModel) -> ModelIdentity {
    let (provider_id, model) = match &model.selection {
        ModelSelection::Harness { model, .. } => (None, model.clone()),
        ModelSelection::Platform {
            provider_id, model, ..
        } => (Some(*provider_id), Some(model.clone())),
    };
    ModelIdentity { provider_id, model }
}

fn pinned_digest(profile: &WorkerProfile) -> Option<String> {
    let (_, hash) = profile.image.rsplit_once("@sha256:")?;
    (hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("sha256:{hash}"))
}

pub(super) fn project(
    ctx: &WorkerExecutionContext,
    profile: Option<&WorkerProfile>,
    subagents: Vec<SubagentVersion>,
) -> Result<DispatchManifest, serde_json::Error> {
    let execution = &ctx.execution;
    let mut autonomy = ctx.spec.autonomy.clone();
    orbit_domain::apply_run_autonomy(&mut autonomy, &execution.input);
    let mut skills = Vec::new();
    for skill in &ctx.skills {
        skills.push(SkillIdentity {
            id: skill.id,
            version: skill.version,
            sha256: digest((&skill.content, &skill.files))?,
        });
    }
    Ok(DispatchManifest {
        agent_version_id: execution.agent_version_id,
        subagents,
        skills,
        model: ctx.model.as_ref().map(identity),
        policy_ids: ctx.tool_policies.iter().map(|rule| rule.id).collect(),
        policy_sha256: digest((&ctx.tool_policies, &ctx.grants, &autonomy))?,
        autonomy_level: autonomy.level,
        approval_mode: autonomy.approval_mode,
        worker_profile_id: profile.map(|p| p.id),
        worker_version: execution.worker_version.clone(),
        harness: execution.harness_kind.clone(),
        // Worker builds and mutable image tags do not establish harness versions.
        harness_version: None,
        image_digest: profile.and_then(pinned_digest),
        direct_github_cli: ctx.env.iter().any(|e| e.env_var == "GH_TOKEN"),
        direct_gitlab_cli: ctx.env.iter().any(|e| e.env_var == "GITLAB_TOKEN"),
    })
}
