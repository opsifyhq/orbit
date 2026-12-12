//! Read-only estimates. Never lease credentials or expose connection configuration.
use super::worker_api::{merge_connections, resolve_grants};
use crate::{
    access::AccessScope, error::ApiError, extract::ApiJson, preflight, state::AppState, team_runs,
};
use axum::{extract::State, Extension, Json};
use orbit_domain::{AgentSpec, AutonomyLevel, PolicyDecision, ToolCall};
use orbit_security::{AuthContext, Permission};
use uuid::Uuid;

#[derive(serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GithubPreviewRequest {
    agent_id: Option<Uuid>,
    team_id: Option<Uuid>,
    profile_id: Option<Uuid>,
    #[serde(default)]
    auto_approve: bool,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GithubPreview {
    agent: String,
    repositories: Vec<String>,
    bound: bool,
    profile: Option<String>,
    direct_cli: Option<bool>,
    read_issue: PolicyDecision,
    push: PolicyDecision,
    create_pr: PolicyDecision,
}

#[utoipa::path(post,path="/api/v1/github-preview",tag="executions",request_body=GithubPreviewRequest,responses((status=200,body=Vec<GithubPreview>)))]
pub async fn preview(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ApiJson(body): ApiJson<GithubPreviewRequest>,
) -> Result<Json<Vec<GithubPreview>>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    auth.require(Permission::AgentsRead)?;
    let access = AccessScope::load(&state, &auth).await?;
    let org = auth.org_id;
    let (agents, team) = match (body.agent_id, body.team_id) {
        (Some(id), None) => (vec![id], None),
        (None, Some(id)) => {
            let team = state.store.get_agent_team(org, id).await?;
            access.require_use(
                "agent team",
                team.owner_user_id,
                team.owner_team_id,
                &team.visibility,
            )?;
            let def = team_runs::parse_definition(&team)?;
            let mut ids: Vec<_> = def.steps.iter().map(|s| s.agent_id).collect();
            preflight::authorize_team_run(
                &state,
                org,
                &access,
                &team,
                &ids,
                &team_runs::team_connection_ids(&def),
            )
            .await?;
            if def.mode == "native" {
                ids.truncate(1);
            }
            (ids, Some(def))
        }
        _ => return Err(ApiError::bad_request("Choose one agent or team")),
    };
    let profile_id = body.profile_id.or_else(|| {
        team.as_ref()
            .filter(|t| t.auto_launch)
            .and_then(|t| t.worker_profile_id)
    });
    let profile =
        if let Some(id) = profile_id.filter(|_| auth.require(Permission::HarnessesRead).is_ok()) {
            let p = state.store.get_worker_profile(org, id).await?;
            access.require_use(
                "worker profile",
                p.owner_user_id,
                p.owner_team_id,
                &p.visibility,
            )?;
            Some(p)
        } else {
            None
        };
    let mut result = Vec::new();
    for id in agents {
        let agent = state.store.get_agent(org, id).await?;
        access.require_use(
            "agent",
            agent.owner_user_id,
            agent.owner_team_id,
            &agent.visibility,
        )?;
        let mut spec = super::parse_spec(&state.store.get_current_version(org, &agent).await?)?;
        preflight::require_spec_references_use(&state, org, &access, &spec).await?;
        if let Some(def) = &team {
            merge_connections(&state, org, def.connection_ids.clone(), &mut spec).await;
            let fixed = team_runs::effective_team_autonomy(
                &state,
                org,
                def,
                id,
                &spec,
                def.mode == "native",
            )
            .await?;
            if body.auto_approve {
                orbit_domain::apply_approval_override(
                    &mut spec.autonomy,
                    Some(orbit_domain::APPROVAL_OVERRIDE_AUTO),
                );
            }
            if let Some((policy, _)) = fixed {
                orbit_domain::apply_team_autonomy(&mut spec.autonomy, Some(&policy));
            }
        }
        result.push(estimate(&state, org, id, agent.name, &spec, profile.as_ref()).await?);
    }
    Ok(Json(result))
}

async fn estimate(
    state: &AppState,
    org: Uuid,
    id: Uuid,
    agent: String,
    spec: &AgentSpec,
    profile: Option<&orbit_store::WorkerProfile>,
) -> Result<GithubPreview, ApiError> {
    let mut view = GithubPreview {
        agent,
        repositories: vec![],
        bound: false,
        profile: profile.map(|p| p.name.clone()),
        direct_cli: Some(false),
        read_issue: PolicyDecision::Deny,
        push: PolicyDecision::Deny,
        create_pr: PolicyDecision::Deny,
    };
    let grants = resolve_grants(&state.store, org, spec).await;
    let rules = state.store.effective_tool_policy_rules(org, id).await?;
    for binding in spec.connectors.iter().filter(|b| b.connector == "github") {
        let Some(cid) = binding.connection_id else {
            continue;
        };
        let row = state.store.get_connection_with_connector(org, cid).await?;
        let conn = row.connection;
        if row.connector_slug != "github" {
            continue;
        }
        let credential = conn.credential_ref.is_some();
        if credential {
            view.direct_cli = profile.map(|p| p.allow_gh);
        }
        // Same first tool-bearing binding rule as the worker. Other bindings
        // can still contribute a CLI token even if they expose no broker tools.
        let scoped: Vec<_> = grants
            .iter()
            .filter(|g| {
                g.connection_id == cid
                    && g.connector == "github"
                    && g.capability != "repo.checkout"
                    && binding.capabilities.contains(&g.capability)
            })
            .cloned()
            .collect();
        if view.bound || scoped.is_empty() {
            continue;
        }
        view.bound = true;
        view.repositories = conn.config["allowedRepositories"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let decision = |cap: &str| {
            let Some(grant) = scoped.iter().find(|g| g.capability == cap) else {
                return PolicyDecision::Deny;
            };
            if !conn.is_usable() || (cap != "issues.get" && !credential) {
                return PolicyDecision::Deny;
            }
            let call = ToolCall {
                tool: format!("github_{}", cap.replace('.', "_")),
                capability: Some(cap.to_owned()),
                effect: Some(grant.effect),
                connection: Some(conn.name.clone()),
                arguments: serde_json::json!({}),
                cwd: None,
            };
            orbit_contracts::connector_decision(
                AutonomyLevel::from_level(spec.autonomy.level).unwrap_or(AutonomyLevel::OBSERVE),
                spec.autonomy.approval_mode,
                &scoped,
                &rules,
                &call,
            )
            .decision
        };
        view.read_issue = decision("issues.get");
        view.push = decision("repo.push");
        view.create_pr = decision("pulls.create");
    }
    Ok(view)
}
