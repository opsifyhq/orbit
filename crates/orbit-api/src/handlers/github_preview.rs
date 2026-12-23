//! Read-only estimates. Never lease credentials. Of a connection's configuration only
//! its repository or project allowlist is shown, which is not a secret.
use super::worker_api::{
    allows_only_reading, connector_catalog, limit_to_connections, merge_connections, resolve_grants,
};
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
    /// `github` (the default) or `gitlab` (#703): the same estimate for either code
    /// host. For GitLab `createPr` is the decision on `merge_requests.create` and
    /// `repositories` is the connection's `allowedProjects`.
    #[serde(default)]
    code_host: Option<String>,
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
    let host = match body.code_host.as_deref() {
        None | Some("github") => orbit_domain::work::CodeHostKind::Github,
        Some("gitlab") => orbit_domain::work::CodeHostKind::Gitlab,
        Some(_) => return Err(ApiError::bad_request("codeHost is github or gitlab")),
    };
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
        let (agent, spec) = match &team {
            Some(def) => team_step_spec(&state, org, &access, def, id, body.auto_approve).await?,
            None => {
                let agent = state.store.get_agent(org, id).await?;
                access.require_use(
                    "agent",
                    agent.owner_user_id,
                    agent.owner_team_id,
                    &agent.visibility,
                )?;
                let mut spec =
                    super::parse_spec(&state.store.get_current_version(org, &agent).await?)?;
                preflight::require_spec_references_use(&state, org, &access, &spec).await?;
                limit_to_connections(&state, org, &mut spec).await?;
                (agent, spec)
            }
        };
        result.push(estimate(&state, org, id, agent.name, &spec, profile.as_ref(), host).await?);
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
    host: orbit_domain::work::CodeHostKind,
) -> Result<GithubPreview, ApiError> {
    use orbit_domain::work::CodeHostKind;
    let found = code_host_decisions(
        state,
        org,
        id,
        spec,
        host.as_str(),
        match host {
            CodeHostKind::Github => &["issues.get", "repo.push", "pulls.create"],
            CodeHostKind::Gitlab => &["issues.get", "repo.push", "merge_requests.create"],
        },
    )
    .await?;
    Ok(GithubPreview {
        agent,
        repositories: found.scope,
        bound: found.bound,
        profile: profile.map(|p| p.name.clone()),
        direct_cli: if found.cli_credential {
            profile.map(|p| match host {
                CodeHostKind::Github => p.allow_gh,
                CodeHostKind::Gitlab => p.allow_glab,
            })
        } else {
            Some(false)
        },
        read_issue: found.decisions[0],
        push: found.decisions[1],
        create_pr: found.decisions[2],
    })
}

/// What the broker would decide for an agent on one code host (#703): the same
/// estimate for GitHub and GitLab.
pub(crate) struct CodeHostDecisions {
    /// A binding of the code host offers the agent broker tools.
    pub bound: bool,
    /// The allow-list of that binding's connection.
    pub scope: Vec<String>,
    /// Some binding of the code host has a credential that `gh` or `glab` may be given.
    pub cli_credential: bool,
    /// One decision per capability asked for, in that order.
    pub decisions: Vec<PolicyDecision>,
}

/// The agent's spec as a step of this team runs it: the team's connections merged in
/// and the team's autonomy applied.
pub(crate) async fn team_step_spec(
    state: &AppState,
    org: Uuid,
    access: &AccessScope,
    def: &team_runs::TeamDefinition,
    agent_id: Uuid,
    auto_approve: bool,
) -> Result<(orbit_store::Agent, AgentSpec), ApiError> {
    let agent = state.store.get_agent(org, agent_id).await?;
    access.require_use(
        "agent",
        agent.owner_user_id,
        agent.owner_team_id,
        &agent.visibility,
    )?;
    let mut spec = super::parse_spec(&state.store.get_current_version(org, &agent).await?)?;
    preflight::require_spec_references_use(state, org, access, &spec).await?;
    merge_connections(state, org, def.connection_ids.clone(), &mut spec).await?;
    let fixed =
        team_runs::effective_team_autonomy(state, org, def, agent_id, &spec, def.mode == "native")
            .await?;
    if auto_approve {
        orbit_domain::apply_approval_override(
            &mut spec.autonomy,
            Some(orbit_domain::APPROVAL_OVERRIDE_AUTO),
        );
    }
    if let Some((policy, _)) = fixed {
        orbit_domain::apply_team_autonomy(&mut spec.autonomy, Some(&policy));
    }
    Ok((agent, spec))
}

pub(crate) async fn code_host_decisions(
    state: &AppState,
    org: Uuid,
    id: Uuid,
    spec: &AgentSpec,
    slug: &str,
    capabilities: &[&str],
) -> Result<CodeHostDecisions, ApiError> {
    let mut view = CodeHostDecisions {
        bound: false,
        scope: vec![],
        cli_credential: false,
        decisions: vec![PolicyDecision::Deny; capabilities.len()],
    };
    let allow_list = if slug == "gitlab" {
        "allowedProjects"
    } else {
        "allowedRepositories"
    };
    let catalog = connector_catalog(&state.store, org, slug).await?;
    let grants = resolve_grants(&state.store, org, spec).await;
    let rules = state.store.effective_tool_policy_rules(org, id).await?;
    for binding in spec.connectors.iter().filter(|b| b.connector == slug) {
        let Some(cid) = binding.connection_id else {
            continue;
        };
        let row = state.store.get_connection_with_connector(org, cid).await?;
        let conn = row.connection;
        if row.connector_slug != slug {
            continue;
        }
        let credential = conn.credential_ref.is_some();
        // A connection that only reads keeps its credential from `gh` and `glab`.
        if credential && !allows_only_reading(&conn.scopes, &catalog) {
            view.cli_credential = true;
        }
        // Same first tool-bearing binding rule as the worker. Other bindings
        // can still contribute a CLI token even if they expose no broker tools.
        let scoped: Vec<_> = grants
            .iter()
            .filter(|g| {
                g.connection_id == cid
                    && g.connector == slug
                    && g.capability != "repo.checkout"
                    && binding.capabilities.contains(&g.capability)
            })
            .cloned()
            .collect();
        if view.bound || scoped.is_empty() {
            continue;
        }
        view.bound = true;
        view.scope = conn.config[allow_list]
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
                tool: format!("{slug}_{}", cap.replace('.', "_")),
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
        view.decisions = capabilities.iter().map(|cap| decision(cap)).collect();
    }
    Ok(view)
}
