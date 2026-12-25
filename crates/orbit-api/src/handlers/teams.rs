//! Agent teams: sequential role handoffs materialized as normal executions.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use serde::Deserialize;
use uuid::Uuid;

use orbit_domain::{
    HarnessKind, TeamAutonomy, TeamAutonomyMode, TriggerSpec, ValidationIssue, WorkflowDefinition,
    WORKFLOW_MODE,
};
use orbit_security::{AuthContext, Permission};
use orbit_store::github_delivery::GithubDeliveryVerification;
use orbit_store::{AgentTeam, TeamRun};

use crate::dto::{AgentTeamView, TeamRunListQuery, TeamRunPage, TeamScopedRunListQuery};
use crate::error::ApiError;
use crate::paging::{Page, PageQuery};
use crate::state::AppState;
use crate::team_runs::{
    announce_cancel, approval_mode_label, auto_launch_step, default_mode, parse_definition,
    start_first_steps, team_connection_ids, validate_requested_repositories, TeamModelOverride,
    TeamRunDetail,
};
use crate::work_sources::{RepositorySpec, WorkSourceDefinition};

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamStepInput {
    pub agent_id: Uuid,
    #[serde(default)]
    pub model: Option<TeamModelOverride>,
}

/// Unknown fields are refused (#E14): a client that posted the GET shape (fields under
/// `spec`) used to get a misleading "at least one step is required".
#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateTeamRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// `pipeline` runs each agent once in order. `native` runs the primary agent only
    /// and materializes the remaining agents as harness-native subagents. `workflow` runs
    /// the graph in `workflow`: steps joined by conditional lines, with parallel
    /// branches, joins and bounded loops.
    #[serde(default = "default_mode")]
    pub mode: String,
    /// The workflow graph. Required when `mode` is `workflow`; `steps` is then derived
    /// from it and may be left out.
    #[serde(default)]
    pub workflow: Option<WorkflowDefinition>,
    /// Shared goal/instruction for the team. Passed to every step as configured system
    /// context, never mixed into the run instruction shown as the task.
    #[serde(default)]
    pub instructions: String,
    /// Structured workspace repository (owner/repo). Instructions alone cannot drive
    /// repository checkout; this is passed to the worker.
    #[serde(default)]
    pub repository: Option<String>,
    /// Optional base/working branch for repository checkout.
    #[serde(default)]
    pub branch: Option<String>,
    /// Team-level model override (optional).
    #[serde(default)]
    pub model: Option<TeamModelOverride>,
    /// Automatic issue discovery/claiming configuration.
    #[serde(default)]
    pub work_source: Option<WorkSourceDefinition>,
    /// Multi-repository workspace. When empty, `repository`/`branch` are used.
    #[serde(default)]
    pub repositories: Vec<RepositorySpec>,
    /// Worker profile used for automatic launch.
    #[serde(default)]
    pub worker_profile_id: Option<Uuid>,
    #[serde(default)]
    pub auto_launch: bool,
    /// Skills materialized for every step in the team.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Harness for team steps. Falls back to the legacy agent harness or org default.
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub connection_ids: Vec<Uuid>,
    /// Native teams only: give each helper agent its own connector bindings. Off by
    /// default so helpers whose connectors were ignored before do not gain tools.
    #[serde(default)]
    pub native_subagent_connections: bool,
    #[serde(default)]
    pub env_mapping_ids: Vec<Uuid>,
    /// Schedule triggers for automatic team runs. Team triggers are schedule-only.
    #[serde(default)]
    pub triggers: Vec<TriggerSpec>,
    /// Per-step wall-clock timeout in seconds. When omitted, each step uses its agent's
    /// own timeout, but at least 3600 seconds.
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    /// Team-wide autonomy policy. Omitted/follow_primary keeps each step agent's own level.
    #[serde(default)]
    pub autonomy: Option<TeamAutonomy>,
    /// The agents in order. Not needed for a workflow.
    #[serde(default)]
    pub steps: Vec<TeamStepInput>,
    /// PATCH only: the team's `updatedAt` as the client read it. When the team changed
    /// since, the update is refused with 409 instead of overwriting the other change.
    #[serde(default)]
    pub expected_updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateTeamRunRequest {
    /// Optional run-specific task. Falls back to the team instruction.
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    /// Ask the worker to auto-approve approvals for this run. It only applies when the
    /// execution's level is already L3+, and never raises the level.
    #[serde(default)]
    pub auto_approve: bool,
    /// Harness for this run (overrides the team's harness). `harnessOverride` is
    /// accepted as a legacy alias, like on agent executions.
    #[serde(default)]
    pub harness: Option<String>,
    /// Legacy alias of `harness`; `harness` wins when both are sent.
    #[serde(default)]
    pub harness_override: Option<String>,
    /// Client-generated key for this run, at most 200 bytes (a longer key is a 422). The
    /// `Idempotency-Key` header takes precedence.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

/// Check the mode and, for a workflow, the graph; then derive `steps` from it so access
/// checks, autonomy elevation, the queue and exports see every agent the workflow uses.
fn prepare_mode(body: &mut CreateTeamRequest) -> Result<(), ApiError> {
    if !matches!(body.mode.as_str(), "pipeline" | "native" | WORKFLOW_MODE) {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "mode",
            "mode must be pipeline, native or workflow",
        )]));
    }
    if body.mode != WORKFLOW_MODE {
        // A graph kept from an earlier save survives a switch to another mode, as long
        // as it is still a valid graph.
        if body
            .workflow
            .as_ref()
            .is_some_and(|workflow| !workflow.validate().is_empty())
        {
            body.workflow = None;
        }
        return Ok(());
    }
    let Some(workflow) = body.workflow.as_mut() else {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "workflow",
            "a workflow team needs a workflow",
        )]));
    };
    for node in &mut workflow.nodes {
        node.name = node.name.trim().to_string();
        node.instructions = node.instructions.trim().to_string();
    }
    let issues = workflow.validate();
    if !issues.is_empty() {
        return Err(ApiError::validation(issues));
    }
    body.steps = workflow
        .agent_ids()
        .into_iter()
        .map(|agent_id| TeamStepInput {
            agent_id,
            model: None,
        })
        .collect();
    Ok(())
}

/// Where a step's agent was given, for a validation message (#438): `steps[i].agentId`,
/// or for a workflow every node that uses the agent (`workflow.nodes[j].agentId`), since
/// a workflow's steps are derived from its nodes.
fn step_agent_paths(body: &CreateTeamRequest, index: usize, agent_id: Uuid) -> Vec<String> {
    if let Some(workflow) = body
        .workflow
        .as_ref()
        .filter(|_| body.mode == WORKFLOW_MODE)
    {
        let paths: Vec<String> = workflow
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.agent_id == agent_id)
            .map(|(position, _)| format!("workflow.nodes[{position}].agentId"))
            .collect();
        if !paths.is_empty() {
            return paths;
        }
    }
    vec![format!("steps[{index}].agentId")]
}

mod source_overlap;

async fn validate_work_source_connection(
    editing: Option<Uuid>,
    state: &AppState,
    org_id: Uuid,
    access: &crate::access::AccessScope,
    source: &WorkSourceDefinition,
    issues: &mut Vec<ValidationIssue>,
) {
    if !source.enabled {
        return;
    }
    let Some(connection_id) = source.connection_id else {
        return;
    };
    match state
        .store
        .get_connection_with_connector(org_id, connection_id)
        .await
    {
        // A connection the caller cannot view is reported exactly like a missing one.
        Ok(connection)
            if !access.can_view(
                connection.connection.owner_user_id,
                connection.connection.owner_team_id,
                &connection.connection.visibility,
            ) =>
        {
            issues.push(ValidationIssue::new(
                "workSource.connectionId",
                format!("unknown connection '{connection_id}'"),
            ))
        }
        // The dispatcher polls and writes outcomes with this credential (#322).
        Ok(connection)
            if !access.can_use(
                connection.connection.owner_user_id,
                connection.connection.owner_team_id,
                &connection.connection.visibility,
            ) =>
        {
            issues.push(ValidationIssue::new(
                "workSource.connectionId",
                format!(
                    "you cannot use connection '{}' for a work source",
                    connection.connection.name
                ),
            ))
        }
        Ok(connection) => {
            if connection.connector_slug != source.provider {
                issues.push(ValidationIssue::new(
                    "workSource.connectionId",
                    format!(
                        "connection belongs to '{}', not '{}'",
                        connection.connector_slug, source.provider
                    ),
                ));
            } else if !connection.connection.is_usable() {
                issues.push(ValidationIssue::new(
                    "workSource.connectionId",
                    format!(
                        "connection '{}' is {}",
                        connection.connection.name, connection.connection.status
                    ),
                ));
            } else if issues.is_empty()
                && !matches!(
                    tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        source_overlap::validate(
                            state,
                            access,
                            editing,
                            source,
                            &connection.connection
                        )
                    )
                    .await,
                    Ok(Ok(()))
                )
            {
                issues.push(ValidationIssue::new(
                    "workSource.connectionId",
                    "Cannot establish distinct instances for overlapping work sources. \
                     Use one API address per instance or disable the overlapping source.",
                ));
            }
        }
        Err(_) => issues.push(ValidationIssue::new(
            "workSource.connectionId",
            format!("unknown connection '{connection_id}'"),
        )),
    }
}

fn work_source_to_json(source: &WorkSourceDefinition) -> serde_json::Value {
    serde_json::to_value(source).unwrap_or(serde_json::Value::Null)
}

fn repositories_to_json(repositories: &[RepositorySpec]) -> serde_json::Value {
    serde_json::json!(repositories)
}

async fn validate_native_primary(
    state: &AppState,
    org_id: Uuid,
    mode: &str,
    team_harness: Option<&str>,
    steps: &[TeamStepInput],
    issues: &mut Vec<ValidationIssue>,
) {
    if mode != "native" {
        return;
    }
    // Agents no longer carry a harness (ADR 0012), so the team's own harness decides first.
    if let Some(harness) = team_harness
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if harness != HarnessKind::OpenCode.as_str() {
            issues.push(ValidationIssue::new(
                "harness",
                "native Agent Teams currently run on OpenCode; choose OpenCode or use pipeline mode",
            ));
        }
        return;
    }
    let Some(primary) = steps.first() else {
        return;
    };
    let Ok(agent) = state.store.get_agent(org_id, primary.agent_id).await else {
        return;
    };
    let Ok(version) = state.store.get_current_version(org_id, &agent).await else {
        return;
    };
    match serde_json::from_value::<orbit_domain::AgentSpec>(version.spec) {
        Ok(spec)
            if spec
                .harness
                .as_ref()
                .map(|harness| harness.kind)
                .unwrap_or(HarnessKind::OpenCode)
                == HarnessKind::OpenCode => {}
        Ok(_) => issues.push(ValidationIssue::new(
            "mode",
            "native Agent Teams currently require an OpenCode primary agent; Pi and other harnesses can use pipeline mode",
        )),
        Err(error) => issues.push(ValidationIssue::new(
            "mode",
            format!("primary agent spec is invalid: {error}"),
        )),
    }
}

/// A step agent a fixed team policy runs less strictly than the agent's own policy.
struct AutonomyElevation {
    agent_id: Uuid,
    name: String,
    baseline: orbit_domain::AutonomyPolicy,
}

/// Validate a fixed team autonomy and authorise any elevation over a step agent's own
/// policy (#385). An elevation is any team policy less strict than the agent's, by level
/// **or** approval mode (see `AutonomyPolicy::is_at_least_as_strict_as`); it needs manage
/// access to that agent. Returns the elevations and the policy to store, whose
/// `elevations` list is recomputed here and never taken from the request. An agent whose
/// policy cannot be read fails the save instead of being skipped.
async fn validate_team_autonomy(
    state: &AppState,
    auth: &AuthContext,
    access: &crate::access::AccessScope,
    autonomy: Option<&TeamAutonomy>,
    steps: &[TeamStepInput],
    issues: &mut Vec<ValidationIssue>,
) -> (Vec<AutonomyElevation>, Option<TeamAutonomy>) {
    let mut elevated = Vec::new();
    let Some(autonomy) = autonomy else {
        return (elevated, None);
    };
    let mut stored = TeamAutonomy {
        elevations: Vec::new(),
        ..autonomy.clone()
    };
    if autonomy.mode != TeamAutonomyMode::Fixed {
        return (elevated, Some(stored));
    }
    if !autonomy.level.is_some_and(|level| (1..=4).contains(&level)) {
        issues.push(ValidationIssue::new(
            "autonomy.level",
            "a fixed team autonomy needs a level from 1 to 4",
        ));
        return (elevated, Some(stored));
    }
    let mut seen = std::collections::HashSet::new();
    for step in steps {
        if !seen.insert(step.agent_id) {
            continue;
        }
        let spec = match state.store.get_agent(auth.org_id, step.agent_id).await {
            Ok(agent) => match state.store.get_current_version(auth.org_id, &agent).await {
                Ok(version) => serde_json::from_value::<orbit_domain::AgentSpec>(version.spec)
                    .map(|spec| (agent, spec))
                    .map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            },
            Err(error) => Err(error.to_string()),
        };
        let (agent, spec) = match spec {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(agent_id = %step.agent_id, %error, "could not read step agent autonomy");
                issues.push(ValidationIssue::new(
                    "autonomy",
                    format!(
                        "could not check the autonomy of step agent '{}'; the team was not saved",
                        step.agent_id
                    ),
                ));
                continue;
            }
        };
        let own = orbit_domain::AutonomyPolicy::of(&spec.autonomy);
        if !autonomy.elevates(own) {
            continue;
        }
        if !access.can_manage(agent.owner_user_id, agent.owner_team_id) {
            let team = autonomy.policy_for(own).unwrap_or(own);
            issues.push(ValidationIssue::new(
                if team.level > own.level {
                    "autonomy.level"
                } else {
                    "autonomy.approvalMode"
                },
                format!(
                    "running agent '{}' at level {} with approval mode {} is less strict than its own policy (level {}, approval mode {}) and requires manage access to that agent",
                    agent.name,
                    team.level,
                    approval_mode_label(team.approval_mode),
                    own.level,
                    approval_mode_label(own.approval_mode),
                ),
            ));
            continue;
        }
        stored.elevations.push(orbit_domain::TeamAutonomyElevation {
            agent_id: agent.id,
            baseline: own,
        });
        elevated.push(AutonomyElevation {
            agent_id: agent.id,
            name: agent.name.clone(),
            baseline: own,
        });
    }
    (elevated, Some(stored))
}

async fn audit_team_autonomy_elevations(
    state: &AppState,
    auth: &AuthContext,
    team_id: Uuid,
    elevated: &[AutonomyElevation],
    autonomy: Option<&TeamAutonomy>,
) {
    if elevated.is_empty() {
        return;
    }
    crate::audit::record(
        state,
        auth,
        "team.autonomy_elevated",
        Some("agent_team"),
        Some(team_id),
        serde_json::json!({
            "level": autonomy.and_then(|autonomy| autonomy.level),
            "approvalMode": autonomy.and_then(|autonomy| autonomy.approval_mode),
            "agents": elevated
                .iter()
                .map(|elevation| serde_json::json!({
                    "id": elevation.agent_id,
                    "name": elevation.name,
                    "from": elevation.baseline.level,
                    "fromApprovalMode": elevation.baseline.approval_mode,
                }))
                .collect::<Vec<_>>(),
        }),
    )
    .await;
}

pub(crate) async fn require_team_view(
    state: &AppState,
    auth: &AuthContext,
    team_id: Uuid,
) -> Result<orbit_store::AgentTeam, ApiError> {
    let team = state.store.get_agent_team(auth.org_id, team_id).await?;
    let access = crate::access::AccessScope::load(state, auth).await?;
    access.require_view(
        "agent team",
        team.owner_user_id,
        team.owner_team_id,
        &team.visibility,
    )?;
    Ok(team)
}

pub(crate) async fn require_team_manage(
    state: &AppState,
    auth: &AuthContext,
    team_id: Uuid,
) -> Result<orbit_store::AgentTeam, ApiError> {
    let team = state.store.get_agent_team(auth.org_id, team_id).await?;
    let access = crate::access::AccessScope::load(state, auth).await?;
    access.require_manage(
        "agent team",
        team.owner_user_id,
        team.owner_team_id,
        &team.visibility,
    )?;
    Ok(team)
}

/// Require use on a team (view plus run). Used by the queue, whose items execute the
/// team's agents and connections.
pub(crate) async fn require_team_use(
    state: &AppState,
    auth: &AuthContext,
    team_id: Uuid,
) -> Result<orbit_store::AgentTeam, ApiError> {
    let team = state.store.get_agent_team(auth.org_id, team_id).await?;
    let access = crate::access::AccessScope::load(state, auth).await?;
    access.require_use(
        "agent team",
        team.owner_user_id,
        team.owner_team_id,
        &team.visibility,
    )?;
    Ok(team)
}

/// What a validated team request stores, plus the autonomy elevations to audit.
struct ValidatedTeam {
    definition: serde_json::Value,
    elevations: Vec<AutonomyElevation>,
    autonomy: Option<TeamAutonomy>,
}

/// Every provider a team definition names in a model override, with where it does.
fn model_providers(definition: &serde_json::Value) -> impl Iterator<Item = (String, String)> {
    let list =
        |value: &serde_json::Value, path: &'static str| -> Vec<(String, serde_json::Value)> {
            value
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(index, item)| {
                    (
                        format!("{path}[{index}].model.provider"),
                        item["model"].clone(),
                    )
                })
                .collect()
        };
    let mut models = vec![("model.provider".to_string(), definition["model"].clone())];
    models.extend(list(&definition["steps"], "steps"));
    models.extend(list(&definition["workflow"]["nodes"], "workflow.nodes"));
    models
        .into_iter()
        .filter_map(|(path, model)| Some((path, model["provider"].as_str()?.to_string())))
}

/// Validation shared by team create and update: normalise the mode, check the request and
/// everything it references for the caller, and build the definition to store.
async fn validate_team_request(
    editing: Option<Uuid>,
    state: &AppState,
    auth: &AuthContext,
    body: &mut CreateTeamRequest,
) -> Result<ValidatedTeam, ApiError> {
    prepare_mode(body)?;
    // Only the fields that are actually wrong (#438): a team with a name but no steps used
    // to be told "name: name is required" as well.
    let mut required = Vec::new();
    if body.name.trim().is_empty() {
        required.push(ValidationIssue::new("name", "name is required"));
    }
    required.extend(orbit_domain::name_length_issue("name", &body.name));
    if body.steps.is_empty() {
        required.push(ValidationIssue::new(
            "steps",
            "at least one step is required",
        ));
    }
    if !required.is_empty() {
        return Err(ApiError::validation(required));
    }
    let mut issues = super::import_portable::team_request_issues(body);
    let access = crate::access::AccessScope::load(state, auth).await?;
    let mut agent_ids = std::collections::BTreeSet::new();
    for (index, step) in body.steps.iter().enumerate() {
        if !agent_ids.insert(step.agent_id) {
            for path in step_agent_paths(body, index, step.agent_id) {
                issues.push(ValidationIssue::new(
                    path,
                    "the same agent cannot appear twice in one team",
                ));
            }
        }
        // An agent the caller cannot view is reported exactly like a missing one.
        let viewable = match state.store.get_agent(auth.org_id, step.agent_id).await {
            Ok(agent) => {
                access.can_view(agent.owner_user_id, agent.owner_team_id, &agent.visibility)
            }
            Err(_) => false,
        };
        if !viewable {
            for path in step_agent_paths(body, index, step.agent_id) {
                issues.push(ValidationIssue::new(
                    path,
                    format!("unknown agent '{}'", step.agent_id),
                ));
            }
        }
    }
    if let Some(source) = &body.work_source {
        validate_work_source_connection(editing, state, auth.org_id, &access, source, &mut issues)
            .await;
    }
    if let Some(profile_id) = body.worker_profile_id {
        let viewable = match state
            .store
            .get_worker_profile(auth.org_id, profile_id)
            .await
        {
            Ok(profile) => access.can_view(
                profile.owner_user_id,
                profile.owner_team_id,
                &profile.visibility,
            ),
            Err(_) => false,
        };
        if !viewable {
            issues.push(ValidationIssue::new(
                "workerProfileId",
                format!("unknown worker setup '{profile_id}'"),
            ));
        }
    }
    issues.extend(
        crate::preflight::unusable_skill_issues(
            state,
            auth.org_id,
            &access,
            &body.skills,
            "skills",
            false,
        )
        .await?,
    );
    let stored = match editing {
        Some(id) => Some(
            state
                .store
                .get_agent_team(auth.org_id, id)
                .await?
                .definition,
        ),
        None => None,
    };
    // A run uses these with the instructions of whoever saved the team, for a runner who
    // may use more than that person: attaching one takes use access, as a model provider
    // below does (#1024). What the team already has was allowed when it was attached.
    let attached = |field: &str, id: Uuid| {
        stored
            .as_ref()
            .and_then(|definition| definition[field].as_array())
            .is_some_and(|ids| ids.iter().any(|value| value == &serde_json::json!(id)))
    };
    for connection_id in &body.connection_ids {
        let issue = match state
            .store
            .get_connection(auth.org_id, *connection_id)
            .await
        {
            Ok(connection)
                if access.can_view(
                    connection.owner_user_id,
                    connection.owner_team_id,
                    &connection.visibility,
                ) =>
            {
                (!attached("connectionIds", *connection_id)
                    && !access.can_use(
                        connection.owner_user_id,
                        connection.owner_team_id,
                        &connection.visibility,
                    ))
                .then(|| format!("you cannot use connection '{}'", connection.name))
            }
            // One the caller cannot view is reported exactly like a missing one.
            _ => Some(format!("unknown connection '{connection_id}'")),
        };
        issues.extend(issue.map(|message| ValidationIssue::new("connectionIds", message)));
    }
    for mapping_id in &body.env_mapping_ids {
        let issue = match state.store.get_env_mapping(auth.org_id, *mapping_id).await {
            Ok(mapping)
                if access.can_view(
                    mapping.owner_user_id,
                    mapping.owner_team_id,
                    &mapping.visibility,
                ) =>
            {
                (!attached("envMappingIds", *mapping_id)
                    && !access.can_use(
                        mapping.owner_user_id,
                        mapping.owner_team_id,
                        &mapping.visibility,
                    ))
                .then(|| format!("you cannot use environment mapping '{}'", mapping.name))
            }
            _ => Some(format!("unknown environment mapping '{mapping_id}'")),
        };
        issues.extend(issue.map(|message| ValidationIssue::new("envMappingIds", message)));
    }
    // The rule of an agent's model, for the models the team sets over it. A provider the
    // team already names was allowed when it was set.
    let named_before: std::collections::HashSet<String> = stored
        .as_ref()
        .map(|definition| model_providers(definition).map(|(_, name)| name).collect())
        .unwrap_or_default();
    let requested = serde_json::json!({
        "model": body.model,
        "steps": body.steps.iter().map(|step| serde_json::json!({ "model": step.model })).collect::<Vec<_>>(),
        "workflow": body.workflow,
    });
    for (path, name) in model_providers(&requested) {
        if named_before.contains(&name) {
            continue;
        }
        match crate::preflight::require_provider_use(state, auth.org_id, &access, &name, &path)
            .await
        {
            Err(error) if error.status.is_client_error() => issues.extend(error.details),
            checked => checked?,
        }
    }
    // The team's harness is parsed when its steps start; an unknown one is refused here
    // instead of being stored.
    if let Some(harness) = &body.harness {
        if let Err(issue) = crate::preflight::parse_harness_issue("harness", harness) {
            issues.push(issue);
        }
    }
    validate_native_primary(
        state,
        auth.org_id,
        &body.mode,
        body.harness.as_deref(),
        &body.steps,
        &mut issues,
    )
    .await;
    let step_ids: Vec<Uuid> = body.steps.iter().map(|step| step.agent_id).collect();
    issues.extend(
        crate::team_runs::native_connector_issues(
            state,
            auth.org_id,
            &body.mode,
            body.native_subagent_connections,
            &step_ids,
            &body.connection_ids,
        )
        .await,
    );
    let (elevations, autonomy) = validate_team_autonomy(
        state,
        auth,
        &access,
        body.autonomy.as_ref(),
        &body.steps,
        &mut issues,
    )
    .await;
    if !issues.is_empty() {
        return Err(ApiError::validation(issues));
    }
    let definition = serde_json::json!({
        "mode": body.mode,
        "instructions": body.instructions.trim(),
        "repository": body.repository.as_deref().map(str::trim).filter(|value| !value.is_empty()),
        "branch": body.branch.as_deref().map(str::trim).filter(|value| !value.is_empty()),
        "workSource": body.work_source.as_ref().map(work_source_to_json),
        "repositories": repositories_to_json(&body.repositories),
        "model": body.model,
        "workerProfileId": body.worker_profile_id,
        "autoLaunch": body.auto_launch,
        "skills": body.skills,
        "harness": body.harness,
        "connectionIds": body.connection_ids,
        "nativeSubagentConnections": body.native_subagent_connections,
        "envMappingIds": body.env_mapping_ids,
        "triggers": body.triggers,
        "timeoutSeconds": body.timeout_seconds,
        "autonomy": autonomy,
        "steps": body.steps.iter().map(|step| serde_json::json!({
            "agentId": step.agent_id,
            "model": step.model,
        })).collect::<Vec<_>>(),
        "workflow": body.workflow,
    });
    Ok(ValidatedTeam {
        definition,
        elevations,
        autonomy,
    })
}

#[utoipa::path(post, path = "/api/v1/agent-teams", tag = "agent-teams", params(crate::handlers::sharing::NewItemAccess), request_body = CreateTeamRequest, responses((status = 201, body = orbit_store::AgentTeam)))]
pub async fn create_team(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    new_access: crate::handlers::sharing::NewItemAccess,
    crate::extract::ApiJson(mut body): crate::extract::ApiJson<CreateTeamRequest>,
) -> Result<(StatusCode, Json<AgentTeam>), ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let new_access = new_access.checked(&state, &auth).await?;
    let ValidatedTeam {
        definition,
        elevations,
        autonomy,
    } = validate_team_request(None, &state, &auth, &mut body).await?;
    let triggers = body.triggers.clone();
    let team = new_access
        .store
        .create_agent_team(
            auth.org_id,
            body.name.trim(),
            body.description.trim(),
            &definition,
            Some(auth.user_id),
        )
        .await?;
    state
        .store
        .sync_team_triggers(
            auth.org_id,
            team.id,
            &triggers,
            team.owner_user_id,
            team.owner_team_id,
            &team.visibility,
        )
        .await?;
    audit_team_autonomy_elevations(&state, &auth, team.id, &elevations, autonomy.as_ref()).await;
    crate::audit::record(
        &state,
        &auth,
        "team.created",
        Some("agent_team"),
        Some(team.id),
        new_access.audited(serde_json::json!({ "name": team.name, "mode": body.mode })),
    )
    .await;
    Ok((StatusCode::CREATED, Json(team)))
}

/// The PATCH body of an agent team, for the OpenAPI document only: the fields of
/// [`CreateTeamRequest`], none required (one left out keeps its stored value), plus
/// `expectedUpdatedAt`. The handler merges the raw JSON (`merge_team_patch`), so the
/// schema is derived from the create request rather than kept as a second copy.
pub struct UpdateTeamRequest;

impl utoipa::PartialSchema for UpdateTeamRequest {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{
            KnownFormat, ObjectBuilder, Schema, SchemaFormat, SchemaType, Type,
        };
        use utoipa::openapi::RefOr;
        let mut schema = <CreateTeamRequest as utoipa::PartialSchema>::schema();
        if let RefOr::T(Schema::Object(object)) = &mut schema {
            object.required.clear();
            // `null` is accepted, as leaving it out is (`merge_team_patch`).
            object.properties.insert(
                "expectedUpdatedAt".into(),
                ObjectBuilder::new()
                    .schema_type(SchemaType::from_iter([Type::String, Type::Null]))
                    .format(Some(SchemaFormat::KnownFormat(KnownFormat::DateTime)))
                    .description(Some(
                        "The team's updatedAt as read; a write over a later change is a 409.",
                    ))
                    .into(),
            );
        }
        schema
    }
}

impl utoipa::ToSchema for UpdateTeamRequest {
    fn schemas(
        schemas: &mut Vec<(
            String,
            utoipa::openapi::RefOr<utoipa::openapi::schema::Schema>,
        )>,
    ) {
        <CreateTeamRequest as utoipa::ToSchema>::schemas(schemas);
    }
}

/// Partial update: fields left out keep their stored value, an explicit `null` clears an
/// optional field. Send `expectedUpdatedAt` (the team's `updatedAt` as read) to refuse a
/// write over someone else's change with 409.
#[utoipa::path(
    patch, path = "/api/v1/agent-teams/{team_id}", tag = "agent-teams",
    request_body(content = inline(UpdateTeamRequest), description = "Any fields of a team to change, and optionally expectedUpdatedAt"),
    responses(
        (status = 200, body = orbit_store::AgentTeam),
        (status = 409, description = "the team changed after `expectedUpdatedAt`"),
    )
)]
pub async fn update_team(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
    crate::extract::ApiJson(patch): crate::extract::ApiJson<serde_json::Value>,
) -> Result<Json<AgentTeam>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let stored = require_team_manage(&state, &auth, team_id).await?;
    let (body, expected_updated_at) = merge_team_patch(&stored, patch)?;
    replace_managed_team(&state, &auth, stored, body, expected_updated_at)
        .await
        .map(Json)
}

/// Validate `body` and store it as the team's whole definition. Shared by PATCH (after
/// merging the patch onto the stored team) and portable import (a full replacement).
pub(crate) async fn replace_team(
    state: &AppState,
    auth: &AuthContext,
    team_id: Uuid,
    body: CreateTeamRequest,
    expected_updated_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<AgentTeam, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    let stored = require_team_manage(state, auth, team_id).await?;
    replace_managed_team(state, auth, stored, body, expected_updated_at).await
}

/// [`replace_team`] for a team the caller was already checked to manage (`stored`), so
/// PATCH does not read the team and the access scope a second time.
async fn replace_managed_team(
    state: &AppState,
    auth: &AuthContext,
    stored: AgentTeam,
    mut body: CreateTeamRequest,
    expected_updated_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<AgentTeam, ApiError> {
    let team_id = stored.id;
    let expected_updated_at = expected_updated_at.or(body.expected_updated_at);
    let ValidatedTeam {
        definition,
        elevations,
        autonomy,
    } = validate_team_request(Some(team_id), state, auth, &mut body).await?;
    let triggers = body.triggers.clone();
    let team = state
        .store
        .update_agent_team(
            auth.org_id,
            team_id,
            body.name.trim(),
            body.description.trim(),
            &definition,
            expected_updated_at,
        )
        .await?;
    state
        .store
        .sync_team_triggers(
            auth.org_id,
            team.id,
            &triggers,
            team.owner_user_id,
            team.owner_team_id,
            &team.visibility,
        )
        .await?;
    audit_team_autonomy_elevations(state, auth, team.id, &elevations, autonomy.as_ref()).await;
    crate::audit::record(
        state,
        auth,
        "team.updated",
        Some("agent_team"),
        Some(team.id),
        serde_json::json!({ "name": team.name, "changed": changed_keys(&stored, &team) }),
    )
    .await;
    Ok(team)
}

/// The stored team as a request, with the fields of `patch` laid over it (#432). Before,
/// PATCH replaced the whole team, so a client that left out `autonomy`,
/// `connectionIds` or `workSource` silently cleared them.
fn merge_team_patch(
    stored: &AgentTeam,
    patch: serde_json::Value,
) -> Result<(CreateTeamRequest, Option<chrono::DateTime<chrono::Utc>>), ApiError> {
    let serde_json::Value::Object(mut patch) = patch else {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "body",
            "the request body must be a JSON object",
        )]));
    };
    let expected_updated_at = match patch.remove("expectedUpdatedAt") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => Some(serde_json::from_value(value).map_err(|_| {
            ApiError::validation(vec![ValidationIssue::new(
                "expectedUpdatedAt",
                "must be an RFC 3339 timestamp, the team's updatedAt",
            )])
        })?),
    };
    let mut merged = match &stored.definition {
        serde_json::Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    merged.insert("name".into(), serde_json::json!(stored.name));
    merged.insert("description".into(), serde_json::json!(stored.description));
    let patched: std::collections::HashSet<String> = patch.keys().cloned().collect();
    for (key, value) in patch {
        merged.insert(key, value);
    }
    // The request refuses unknown fields. One the client sent is an error; one that only
    // the stored definition carries (written by an older release) is dropped.
    loop {
        match serde_path_to_error::deserialize::<_, CreateTeamRequest>(serde_json::Value::Object(
            merged.clone(),
        )) {
            Ok(body) => return Ok((body, expected_updated_at)),
            Err(error) => {
                let message = error.inner().to_string();
                if let Some(field) = unknown_field(&message) {
                    if !patched.contains(field) && merged.remove(field).is_some() {
                        continue;
                    }
                }
                let path = error.path().to_string();
                let path = if path == "." {
                    "body".to_string()
                } else {
                    path
                };
                // The kind of value, never the value: it may be a credential.
                return Err(ApiError::validation(vec![ValidationIssue::new(
                    path,
                    crate::extract::redact_values(&message),
                )]));
            }
        }
    }
}

/// The field named by serde's "unknown field `x`, expected …" message.
fn unknown_field(message: &str) -> Option<&str> {
    let rest = message.strip_prefix("unknown field `")?;
    rest.split('`').next()
}

/// Top-level team fields whose stored value changed, for the audit entry.
fn changed_keys(before: &AgentTeam, after: &AgentTeam) -> Vec<String> {
    let mut keys = Vec::new();
    if before.name != after.name {
        keys.push("name".to_string());
    }
    if before.description != after.description {
        keys.push("description".to_string());
    }
    let empty = serde_json::Map::new();
    let old = before.definition.as_object().unwrap_or(&empty);
    let new = after.definition.as_object().unwrap_or(&empty);
    let mut names: std::collections::BTreeSet<&String> = old.keys().collect();
    names.extend(new.keys());
    for name in names {
        if old.get(name) != new.get(name) {
            keys.push(name.clone());
        }
    }
    keys
}

#[utoipa::path(get, path = "/api/v1/agent-teams", tag = "agent-teams", params(PageQuery), responses((status = 200, body = Page<AgentTeamView>)))]
pub async fn list_teams(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<AgentTeamView>>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let teams = state
        .store
        .list_agent_teams(auth.org_id, Some(&access.store_access()))
        .await?
        .into_iter()
        .map(|team| AgentTeamView::for_caller(team, &access))
        .collect();
    Ok(Json(Page::from_vec(teams, &query, 100)?))
}

#[utoipa::path(get, path = "/api/v1/agent-teams/{team_id}", tag = "agent-teams", responses((status = 200, body = AgentTeamView)))]
pub async fn get_team(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
) -> Result<Json<AgentTeamView>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let team = state.store.get_agent_team(auth.org_id, team_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_view(
        "agent team",
        team.owner_user_id,
        team.owner_team_id,
        &team.visibility,
    )?;
    Ok(Json(AgentTeamView::for_caller(team, &access)))
}

#[utoipa::path(delete, path = "/api/v1/agent-teams/{team_id}", tag = "agent-teams", responses((status = 204), (status = 409, description = "A responsibility that is not retired acts through the team; `details` lists them (path `usedBy`). Nothing was stopped", body = crate::error::ErrorEnvelope)))]
pub async fn delete_team(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    require_team_manage(&state, &auth, team_id).await?;
    // Before anything is stopped: a refused delete must leave the team's work running.
    state
        .store
        .check_delete_agent_team(auth.org_id, team_id)
        .await?;
    // Deleting the team detaches its executions (`team_run_id` is ON DELETE SET NULL),
    // so ask live ones to stop first; nothing would stop them afterwards (#299). The runs
    // are marked cancelled before the sweep, so a step starting meanwhile stops its own
    // execution instead of slipping past the sweep (#393).
    state
        .store
        .cancel_running_team_runs(auth.org_id, team_id, "team deleted")
        .await?;
    let cancelled = state
        .store
        .request_team_cancel(auth.org_id, team_id)
        .await?;
    announce_cancel(&state, auth.org_id, &cancelled).await;
    let team = state.store.get_agent_team(auth.org_id, team_id).await?;
    state.store.delete_agent_team(auth.org_id, team_id).await?;
    crate::audit::record(
        &state,
        &auth,
        "team.deleted",
        Some("agent_team"),
        Some(team_id),
        serde_json::json!({ "name": team.name, "cancelledExecutions": cancelled.len() }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// A person's decision on a workflow step that needs attention.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChooseStepOutcomeRequest {
    /// One of the outcomes the step declares.
    pub outcome: String,
    /// Why, for the audit log. At most 500 characters.
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RetryStepRequest {
    /// Why, for the audit log. At most 500 characters.
    #[serde(default)]
    pub reason: Option<String>,
}

/// The parked step of a live workflow run, with the workflow step it ran, for whoever
/// may run the team. Everything else is a 404 or a 409 that says why.
async fn parked_step(
    state: &AppState,
    auth: &AuthContext,
    run_id: Uuid,
    step_id: Uuid,
) -> Result<
    (
        orbit_store::TeamRun,
        orbit_domain::WorkflowDefinition,
        Vec<orbit_store::TeamStep>,
        orbit_store::TeamStep,
    ),
    ApiError,
> {
    auth.require(Permission::ExecutionsCreate)?;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    require_team_use(state, auth, run.team_id).await?;
    let steps = state.store.list_team_steps(run.id).await?;
    let step = steps
        .iter()
        .find(|step| step.id == step_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("team run step"))?;
    if run.status != "running" {
        return Err(ApiError::conflict("the team run already ended"));
    }
    if step.status != orbit_domain::workflow::STEP_NEEDS_ATTENTION {
        return Err(ApiError::conflict(format!(
            "the step is {} and does not wait for a decision",
            step.status
        )));
    }
    let workflow = crate::team_runs::run_definition(&run)
        .and_then(|definition| definition.workflow)
        .ok_or_else(|| ApiError::conflict("the run is not a workflow run"))?;
    Ok((run, workflow, steps, step))
}

/// Advance a run after a decision. The decision is stored; if this fails the
/// background loop advances the run.
async fn advance_after_decision(state: &AppState, run: orbit_store::TeamRun) {
    let run_id = run.id;
    if let Err(error) = crate::team_runs::advance(state, run).await {
        tracing::warn!(%error, %run_id, "advancing the run after a step decision failed; the loop retries");
    }
}

/// #610: choose the outcome of a workflow step that finished without reporting one.
/// The label must be one the step declares in the run as it was frozen. The choice
/// routes the workflow like a report does and is recorded as the caller's
/// (`reportedVia: operator`, audit action `team_run.step.outcome_chosen`). It is not
/// evidence of anything outside the workflow. A step that hands on data cannot be
/// settled this way: a chosen outcome has no data, so such a step is retried.
#[utoipa::path(post, path = "/api/v1/team-runs/{run_id}/steps/{step_id}/outcome", tag = "agent-teams", request_body = ChooseStepOutcomeRequest, responses((status = 200, body = TeamRunDetail), (status = 409, description = "the run ended, the step does not wait for a decision, or it hands on data"), (status = 422, description = "not an outcome of the step")))]
pub async fn choose_step_outcome(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((run_id, step_id)): Path<(Uuid, Uuid)>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ChooseStepOutcomeRequest>,
) -> Result<Json<TeamRunDetail>, ApiError> {
    let (run, workflow, _, step) = parked_step(&state, &auth, run_id, step_id).await?;
    let reason = super::responsibilities::bounded_reason(body.reason.as_deref())?;
    let node = step
        .node_id
        .as_deref()
        .and_then(|id| workflow.node(id))
        .ok_or_else(|| ApiError::conflict("the step is not in the run's workflow"))?;
    if node.output_schema.is_some() {
        return Err(ApiError::conflict(
            "this step hands data to the next step and a chosen outcome has none; retry the step instead",
        ));
    }
    if !node.artifacts.is_empty() {
        return Err(ApiError::conflict(
            "this step hands artifacts to the next step and a chosen outcome has none; retry the step instead",
        ));
    }
    let outcome = orbit_contracts::step_result::declared_label(&node.outcomes, &body.outcome)
        .map_err(|refusal| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                refusal.code(),
                format!("'{}' is {refusal}", body.outcome),
            )
        })?;
    let decided = state
        .store
        .decide_parked_team_step(auth.org_id, run.id, step.id, Some(&outcome))
        .await?
        .ok_or_else(|| ApiError::conflict("the step no longer waits for a decision"))?;
    crate::audit::record(
        &state,
        &auth,
        "team_run.step.outcome_chosen",
        Some("team_run"),
        Some(run.id),
        serde_json::json!({
            "stepId": decided.id,
            "step": decided.node_id,
            "attempt": decided.attempt,
            "outcome": outcome,
            "reason": reason,
            "waitedFor": step.error,
        }),
    )
    .await;
    advance_after_decision(&state, run).await;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    let steps = state.store.list_team_steps(run.id).await?;
    Ok(Json(TeamRunDetail { run, steps }))
}

/// #610: run a workflow step that needs attention again. The parked step becomes
/// history (`retried`) and the run starts the same workflow step once more through
/// its ordinary rules: permissions, autonomy and limits are checked as for any step,
/// and the new run counts against the step's limit. The agent does its work again,
/// so anything it already changed outside ORBIT may be changed twice: that is the
/// caller's decision, recorded as `team_run.step.retried`.
#[utoipa::path(post, path = "/api/v1/team-runs/{run_id}/steps/{step_id}/retry", tag = "agent-teams", request_body = RetryStepRequest, responses((status = 200, body = TeamRunDetail), (status = 409, description = "the run ended, the step does not wait for a decision, or it reached its limit")))]
pub async fn retry_step(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((run_id, step_id)): Path<(Uuid, Uuid)>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<RetryStepRequest>,
) -> Result<Json<TeamRunDetail>, ApiError> {
    let (run, workflow, steps, step) = parked_step(&state, &auth, run_id, step_id).await?;
    let reason = super::responsibilities::bounded_reason(body.reason.as_deref())?;
    let node = step
        .node_id
        .as_deref()
        .and_then(|id| workflow.node(id))
        .ok_or_else(|| ApiError::conflict("the step is not in the run's workflow"))?;
    // Refused here, before anything changes: past its limit the run would fail.
    let runs = steps
        .iter()
        .filter(|other| other.node_id == step.node_id)
        .count() as u32;
    if runs >= node.max_runs() {
        return Err(ApiError::conflict(format!(
            "step '{}' reached its limit of {} runs in this run; {}cancel the run",
            node.name.trim(),
            node.max_runs(),
            if node.output_schema.is_some() || !node.artifacts.is_empty() {
                ""
            } else {
                "choose its outcome or "
            }
        )));
    }
    if steps.len() >= orbit_domain::workflow::WORKFLOW_MAX_STEPS_PER_RUN {
        return Err(ApiError::conflict(
            "the run reached its limit of steps; choose the outcome or cancel the run",
        ));
    }
    let decided = state
        .store
        .decide_parked_team_step(auth.org_id, run.id, step.id, None)
        .await?
        .ok_or_else(|| ApiError::conflict("the step no longer waits for a decision"))?;
    crate::audit::record(
        &state,
        &auth,
        "team_run.step.retried",
        Some("team_run"),
        Some(run.id),
        serde_json::json!({
            "stepId": decided.id,
            "step": decided.node_id,
            "attempt": decided.attempt,
            "reason": reason,
            "waitedFor": step.error,
        }),
    )
    .await;
    advance_after_decision(&state, run).await;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    let steps = state.store.list_team_steps(run.id).await?;
    Ok(Json(TeamRunDetail { run, steps }))
}

/// Stop a team run: request cancellation of its live executions, mark the run
/// `cancelled` and cancel the queue item it was started for, if any.
#[utoipa::path(post, path = "/api/v1/team-runs/{run_id}/cancel", tag = "agent-teams", responses((status = 200, body = TeamRunDetail), (status = 409, description = "the run already ended")))]
pub async fn cancel_run(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
) -> Result<Json<TeamRunDetail>, ApiError> {
    auth.require(Permission::ExecutionsCancel)?;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    require_team_use(&state, &auth, run.team_id).await?;
    if run.status != "running" {
        return Err(ApiError::conflict("the team run already ended"));
    }
    let cancelled = state
        .store
        .request_team_run_cancel(auth.org_id, run_id)
        .await?;
    announce_cancel(&state, auth.org_id, &cancelled).await;
    let run = state
        .store
        .finish_team_run(run_id, "cancelled", None, Some("cancelled by operator"))
        .await?
        .ok_or_else(|| ApiError::conflict("the team run already ended"))?;
    // Sweep again now that the run is marked: a step started meanwhile may have created
    // an execution the first sweep missed (#393).
    let late = state
        .store
        .request_team_run_cancel(auth.org_id, run_id)
        .await?;
    announce_cancel(&state, auth.org_id, &late).await;
    let cancelled: Vec<_> = cancelled.into_iter().chain(late).collect();
    // The run is over; its steps must not keep saying they are running.
    state
        .store
        .close_running_team_steps(run_id, "cancelled", None)
        .await?;
    // Mirror the cancel to the source issue (claim label removed) and close the queue
    // item; on a connector error the item stays `running` and the outcome loop retries.
    crate::team_outcomes::close_cancelled_queue_loop(&state, &run, "team run cancelled").await;
    crate::audit::record(
        &state,
        &auth,
        "team_run.cancelled",
        Some("team_run"),
        Some(run_id),
        serde_json::json!({ "executions": cancelled.iter().map(|e| e.id).collect::<Vec<_>>() }),
    )
    .await;
    let steps = state.store.list_team_steps(run.id).await?;
    Ok(Json(TeamRunDetail { run, steps }))
}

/// The stored comparison of this run's write receipts with the code host: GitHub
/// for a run with a completion snapshot, GitLab for a run held to a delivery binding.
#[utoipa::path(get, path = "/api/v1/team-runs/{run_id}/delivery", tag = "agent-teams", responses((status = 200, body = GithubDeliveryVerification), (status = 404, description = "nothing was verified for this run")))]
pub async fn get_run_delivery(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
) -> Result<Json<GithubDeliveryVerification>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    require_team_view(&state, &auth, run.team_id).await?;
    // A run has one contract: a version 1 result, or the result of its version 2
    // binding (#698). Both have the same shape.
    let stored = match state
        .store
        .get_delivery_verification(auth.org_id, run.id)
        .await?
    {
        Some(stored) => Some(stored),
        None => {
            state
                .store
                .get_bound_delivery_verification(auth.org_id, run.id)
                .await?
        }
    };
    stored
        .map(Json)
        .ok_or_else(|| ApiError::not_found("delivery verification"))
}

/// Read the code host again and replace the stored result. Read-only: it never pushes,
/// creates, closes or merges anything, and it does not change the run or its issue.
#[utoipa::path(post, path = "/api/v1/team-runs/{run_id}/delivery/verify", tag = "agent-teams", responses((status = 200, body = GithubDeliveryVerification), (status = 404, description = "the run declares no pull request to verify"), (status = 409, description = "the run is still active, or its delivery binding cannot be read")))]
pub async fn verify_run_delivery(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
) -> Result<Json<GithubDeliveryVerification>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    require_team_use(&state, &auth, run.team_id).await?;
    if !matches!(run.status.as_str(), "succeeded" | "failed" | "cancelled") {
        return Err(ApiError::conflict(
            "only terminal team runs can be verified",
        ));
    }
    let result = match crate::gitlab_delivery::reader(&run) {
        crate::gitlab_delivery::Reader::Bound(binding) => {
            crate::gitlab_delivery::verify_run(&state, &run, &binding).await
        }
        crate::gitlab_delivery::Reader::Github => {
            crate::github_delivery::verify_run(&state, &run).await
        }
        crate::gitlab_delivery::Reader::Invalid(reason) => {
            return Err(ApiError::conflict(format!(
                "the run's delivery binding cannot be read: {reason}"
            )))
        }
    }
    .map_err(|error| super::read_failed(error, "delivery verification"))?
    .ok_or_else(|| ApiError::not_found("delivery verification"))?;
    crate::audit::record(
        &state,
        &auth,
        "team_run.delivery_verified",
        Some("team_run"),
        Some(run_id),
        serde_json::json!({ "status": result.status }),
    )
    .await;
    Ok(Json(result))
}

/// Whether the run's source issue shows its outcome: one entry per operation (#662).
/// Empty when the run has no source issue to update.
#[utoipa::path(get, path = "/api/v1/team-runs/{run_id}/issue-sync", tag = "agent-teams", responses((status = 200, body = Vec<orbit_contracts::issue_sync::IssueSync>)))]
pub async fn get_run_issue_sync(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
) -> Result<Json<Vec<orbit_contracts::issue_sync::IssueSync>>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    require_team_view(&state, &auth, run.team_id).await?;
    Ok(Json(state.store.issue_sync(auth.org_id, run.id).await?))
}

/// Try the outstanding comment and label operations again, now. It only writes to the
/// issue: no execution starts, no branch is pushed and no pull request is created.
#[utoipa::path(post, path = "/api/v1/team-runs/{run_id}/issue-sync/retry", tag = "agent-teams", responses((status = 200, body = Vec<orbit_contracts::issue_sync::IssueSync>), (status = 409, description = "nothing is outstanding")))]
pub async fn retry_run_issue_sync(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
) -> Result<Json<Vec<orbit_contracts::issue_sync::IssueSync>>, ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    require_team_use(&state, &auth, run.team_id).await?;
    let operations = state.store.retry_issue_sync(auth.org_id, run.id).await?;
    if operations.is_empty() {
        return Err(ApiError::conflict(
            "no issue synchronization is outstanding for this run",
        ));
    }
    crate::issue_sync::run_now(&state, run.id).await;
    let result = state.store.issue_sync(auth.org_id, run.id).await?;
    crate::audit::record(
        &state,
        &auth,
        "team_run.issue_sync_retried",
        Some("team_run"),
        Some(run_id),
        serde_json::json!({
            "operations": operations,
            "states": result.iter().map(|op| op.state.as_str()).collect::<Vec<_>>(),
        }),
    )
    .await;
    Ok(Json(result))
}

/// Start a fresh team run from a terminal run's input and definition snapshot.
#[utoipa::path(post, path = "/api/v1/team-runs/{run_id}/rerun", tag = "agent-teams", params(("Idempotency-Key" = Option<String>, Header, description = "Client-generated key for this rerun, at most 200 bytes (a longer key is a 422). A repeated key returns the run the first request created (200).")), responses((status = 201, body = TeamRunDetail), (status = 200, body = TeamRunDetail, description = "A rerun with this idempotency key already exists and is returned"), (status = 409, description = "the run is still active")))]
pub async fn rerun_run(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
    headers: axum::http::HeaderMap,
) -> Result<(StatusCode, Json<TeamRunDetail>), ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    let original = state.store.get_team_run(auth.org_id, run_id).await?;
    // Checked before anything about the run is said or written.
    let team = require_team_use(&state, &auth, original.team_id).await?;
    if !matches!(
        original.status.as_str(),
        "succeeded" | "failed" | "cancelled"
    ) {
        return Err(ApiError::conflict("only terminal team runs can be rerun"));
    }
    let key = super::idempotency_key(&headers, None)?;
    let idempotency_key = super::rerun_key(original.id, key.as_deref());
    // Before the recovery check: the run a repeated request asks for may have used up the
    // one rerun a resolution allows.
    if key.is_some() {
        if let Some(existing) = state
            .store
            .get_team_run_by_idempotency_key(auth.org_id, &idempotency_key)
            .await?
        {
            return replay_team_run(&state, existing, team.id).await;
        }
    }
    // A run that wrote to its code host without completing is not repeated blindly
    // (#663, #702).
    // A queue item's attempt is restarted from the queue, where the item's hold
    // applies. Any other run (a rerun of an earlier one) needs a recorded absence,
    // which allows exactly one rerun.
    let hold = crate::recovery::run_hold(&state, &original)
        .await
        .map_err(|error| super::read_failed(error, "the recovery check"))?;
    let recovered = match hold {
        None => false,
        Some(hold) => {
            let refusal = hold.refusal(crate::recovery::host_of(&original));
            if state.store.team_run_is_queue_attempt(original.id).await? {
                return Err(ApiError::conflict(format!(
                    "{refusal}; this run belongs to a queue item and is restarted from the queue"
                )));
            }
            if !state.store.consume_absence_resolution(original.id).await? {
                return Err(ApiError::conflict(refusal));
            }
            true
        }
    };
    let started = rerun_checked(
        &state,
        &auth,
        &team,
        original.clone(),
        recovered,
        &idempotency_key,
    )
    .await;
    if started.is_err() && recovered {
        // The start did not happen: the resolution still allows one.
        if let Err(error) = state.store.restore_absence_resolution(original.id).await {
            tracing::warn!(%error, run_id = %original.id, "could not restore an unused resolution");
        }
    }
    started
}

async fn rerun_checked(
    state: &AppState,
    auth: &AuthContext,
    team: &AgentTeam,
    original: orbit_store::TeamRun,
    recovered: bool,
    idempotency_key: &str,
) -> Result<(StatusCode, Json<TeamRunDetail>), ApiError> {
    let access = crate::access::AccessScope::load(state, auth).await?;
    if state.store.belongs_to_completed_item(&original).await? {
        return Err(ApiError::conflict(
            "This queue item is complete. Create a new work item for another delivery.",
        ));
    }
    let definition = crate::team_runs::run_definition(&original)
        .ok_or_else(|| ApiError::conflict("the original run has no definition snapshot"))?;
    let step_agent_ids: Vec<Uuid> = definition.steps.iter().map(|step| step.agent_id).collect();
    crate::preflight::authorize_team_run(
        state,
        auth.org_id,
        &access,
        team,
        &step_agent_ids,
        &crate::team_runs::team_connection_ids(&definition),
    )
    .await?;
    let issues = crate::team_runs::native_connector_issues(
        state,
        auth.org_id,
        &definition.mode,
        definition.native_subagent_connections,
        &step_agent_ids,
        &crate::team_runs::team_connection_ids(&definition),
    )
    .await;
    if !issues.is_empty() {
        return Err(ApiError::validation(issues));
    }

    let mut input = original.input.clone();
    // Auto-approval is a privilege, not a property of the old run. After a recovery it
    // is never carried over: the new attempt's writes get their own decisions.
    if recovered || !auth.can(Permission::ApprovalsDecide) {
        if let Some(object) = input.as_object_mut() {
            object.insert("autoApprove".into(), serde_json::json!(false));
        }
    }
    if let Some(object) = input.as_object_mut() {
        object.insert("rerunOf".into(), serde_json::json!(original.id));
        // Only a person runs a run again, whoever started the original.
        object.insert("startedBy".into(), serde_json::json!("person"));
    }
    // A rerun is another attempt on the same frozen work (ADR 0020): the binding of a
    // version 2 run is carried over for the new run's id, so evidence of the first
    // attempt is not evidence of the second. A contract that does not read back is
    // refused; it is never rerun as work without a policy.
    let run_id = orbit_domain::new_id();
    // A contract this build does not run (ADR 0023) is not run again either.
    orbit_contracts::binding::contract_version(&original.input).map_err(ApiError::conflict)?;
    if original.input.get("deliveryBinding").is_some() {
        let binding =
            orbit_contracts::binding::DeliveryBinding::from_run_input(original.id, &original.input)
                .and_then(|binding| binding.ok_or("missing delivery binding"))
                .map_err(|reason| {
                    ApiError::conflict(format!(
                        "the original run's delivery binding cannot be read: {reason}"
                    ))
                })?;
        input["deliveryBinding"] = serde_json::json!(binding.for_attempt(run_id));
    }
    let run = match state
        .store
        .create_team_run_as(
            auth.org_id,
            original.team_id,
            run_id,
            &input,
            Some(auth.user_id),
            Some(idempotency_key),
        )
        .await
    {
        Ok(run) => run,
        // Two requests with the same key raced past the lookup.
        Err(error) if error.is_unique_violation() => {
            let existing = state
                .store
                .get_team_run_by_idempotency_key(auth.org_id, idempotency_key)
                .await?
                .ok_or_else(|| ApiError::conflict("this idempotency key is being used"))?;
            return replay_team_run(state, existing, team.id).await;
        }
        Err(error) => return Err(error.into()),
    };
    let started = async {
        let first = start_first_steps(state, &run, &definition).await?;
        for step in &first.started {
            auto_launch_step(state, &run, &definition, step, Some(auth)).await?;
        }
        Ok::<_, ApiError>(first)
    }
    .await;
    match started {
        Ok(_) => {}
        Err(error) => {
            if let Ok(cancelled) = state
                .store
                .request_team_run_cancel(run.org_id, run.id)
                .await
            {
                announce_cancel(state, run.org_id, &cancelled).await;
            }
            let _ = state
                .store
                .update_team_run(run.id, "failed", None, Some(&error.message))
                .await;
            return Err(error);
        }
    };
    crate::audit::record(
        state,
        auth,
        "team_run.rerun",
        Some("team_run"),
        Some(run.id),
        serde_json::json!({ "rerunOf": original.id, "teamId": original.team_id }),
    )
    .await;
    // Listed again so the steps carry `agentName`, like `GET /team-runs/{id}`.
    let steps = state.store.list_team_steps(run.id).await?;
    Ok((StatusCode::CREATED, Json(TeamRunDetail { run, steps })))
}

#[utoipa::path(
    post,
    path = "/api/v1/agent-teams/{team_id}/runs",
    tag = "agent-teams",
    request_body = CreateTeamRunRequest,
    params(("Idempotency-Key" = Option<String>, Header, description = "Client-generated key for this run, at most 200 bytes (a longer key is a 422). Takes precedence over the `idempotencyKey` body field. A repeated key returns the run created by the first request (200); reusing it for a different team is a 409. Keys starting with `team:`, `trigger:`, `runtime:`, `rerun:` or `work:` are reserved and return 422.")),
    responses(
        (status = 201, body = TeamRunDetail, description = "The run was started"),
        (status = 200, body = TeamRunDetail, description = "A run with this idempotency key already exists and is returned")
    )
)]
pub async fn create_run(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateTeamRunRequest>,
) -> Result<(StatusCode, Json<TeamRunDetail>), ApiError> {
    auth.require(Permission::ExecutionsCreate)?;
    // #194: auto-approve skips human review, so it needs the right to decide approvals.
    if body.auto_approve && !auth.can(Permission::ApprovalsDecide) {
        return Err(ApiError::forbidden(
            "autoApprove requires the approvals:decide permission",
        ));
    }
    // executions_per_day is enforced in start_step, which creates the step execution for
    // manual, queued and dispatcher auto-run starts alike.
    // Running a team needs use (not just view) on the team, its step agents' connections
    // and providers, and the team's shared connections (#140).
    let team = state.store.get_agent_team(auth.org_id, team_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_view(
        "agent team",
        team.owner_user_id,
        team.owner_team_id,
        &team.visibility,
    )?;
    let definition = parse_definition(&team)?;
    let step_agent_ids: Vec<Uuid> = definition.steps.iter().map(|step| step.agent_id).collect();
    crate::preflight::authorize_team_run(
        &state,
        auth.org_id,
        &access,
        &team,
        &step_agent_ids,
        &team_connection_ids(&definition),
    )
    .await?;
    let issues = crate::team_runs::native_connector_issues(
        &state,
        auth.org_id,
        &definition.mode,
        definition.native_subagent_connections,
        &step_agent_ids,
        &team_connection_ids(&definition),
    )
    .await;
    if !issues.is_empty() {
        return Err(ApiError::validation(issues));
    }
    let idempotency_key = super::idempotency_key(&headers, body.idempotency_key.clone())?;
    super::executions::refuse_reserved_idempotency_key(idempotency_key.as_deref())?;
    // A retried start returns the first run before quota checks, so a client retry never
    // starts a second run or sees a spurious limit error. Only a run of this team is
    // returned, after the same use checks as a new start: access was checked for this team,
    // not for whichever run carries the key.
    if let Some(key) = &idempotency_key {
        if let Some(existing) = state
            .store
            .get_team_run_by_idempotency_key(auth.org_id, key)
            .await?
        {
            return replay_team_run(&state, existing, team.id).await;
        }
    }
    validate_requested_repositories(&definition, &body.payload)?;
    // The run's harness is parsed when its steps start, after the run is stored and
    // audited. An unknown or unavailable one is refused before, as for an execution.
    // Checked in the order step creation picks it: the run payload's `harnessOverride`
    // (set below from `harness`, or sent by older clients in the payload), then the
    // team's harness.
    let payload_override = body
        .payload
        .get("harnessOverride")
        .and_then(serde_json::Value::as_str);
    if let Some(harness) = body
        .harness
        .as_deref()
        .or(body.harness_override.as_deref())
        .or(payload_override)
        .or(definition.harness.as_deref())
    {
        let kind = crate::preflight::parse_harness("harness", harness)?;
        crate::preflight::require_harness_available(&state, auth.org_id, kind).await?;
    }
    let requested_task = body.task.trim();
    let configured_instructions = definition.instructions.trim();
    if requested_task.is_empty() && configured_instructions.is_empty() {
        return Err(ApiError::validation(vec![ValidationIssue::new(
            "task",
            "task or team instructions are required",
        )]));
    }
    // If the caller supplied no task, the configured goal becomes the run instruction
    // and is not duplicated as system context.
    let (task, instructions) = if requested_task.is_empty() {
        (configured_instructions.to_string(), String::new())
    } else {
        (requested_task.to_string(), definition.instructions.clone())
    };
    let mut payload = body.payload.clone();
    if !payload.is_object() {
        payload = serde_json::json!({});
    }
    if payload
        .get("repository")
        .and_then(|value| value.as_str())
        .is_none()
    {
        if let Some(repository) = &definition.repository {
            payload["repository"] = serde_json::json!(repository);
        }
    }
    if payload
        .get("branch")
        .and_then(|value| value.as_str())
        .is_none()
    {
        if let Some(branch) = &definition.branch {
            payload["branch"] = serde_json::json!(branch);
        }
    }
    if !definition.repositories.is_empty() && payload.get("repositories").is_none() {
        payload["repositories"] = serde_json::json!(definition.repositories);
    }
    // Stored under the run payload's historical `harnessOverride` key, where step
    // creation reads it.
    if let Some(harness) = body.harness.as_ref().or(body.harness_override.as_ref()) {
        payload["harnessOverride"] = serde_json::json!(harness);
    }
    let input = serde_json::json!({
        "task": task,
        "instructions": instructions,
        "payload": payload,
        "definition": definition,
        "autoApprove": body.auto_approve,
    });
    let run = match state
        .store
        .create_team_run_with_key(
            auth.org_id,
            team.id,
            &input,
            Some(auth.user_id),
            idempotency_key.as_deref(),
        )
        .await
    {
        Ok(run) => run,
        // Two requests with the same key raced past the lookup; the loser returns the
        // winner's run.
        Err(error) if error.is_unique_violation() && idempotency_key.is_some() => {
            let key = idempotency_key.as_deref().unwrap_or_default();
            let existing = state
                .store
                .get_team_run_by_idempotency_key(auth.org_id, key)
                .await?
                .ok_or_else(|| ApiError::conflict("this idempotency key is being used"))?;
            return replay_team_run(&state, existing, team.id).await;
        }
        Err(error) => return Err(error.into()),
    };
    crate::audit::record(
        &state,
        &auth,
        "team_run.started",
        Some("team_run"),
        Some(run.id),
        serde_json::json!({
            "teamId": team.id,
            "autoApprove": body.auto_approve,
            "idempotencyKey": idempotency_key,
        }),
    )
    .await;
    let started = async {
        let first = start_first_steps(&state, &run, &definition).await?;
        for step in &first.started {
            auto_launch_step(&state, &run, &definition, step, Some(&auth)).await?;
        }
        Ok::<_, ApiError>(first)
    }
    .await;
    match started {
        Ok(_) => {}
        Err(error) => {
            // The run exists and a workflow may have started some of its parallel first
            // steps: end it before reporting the error, so a client that retries does not
            // leave a second run behind (#431). Ending the run closes its steps.
            if let Ok(cancelled) = state
                .store
                .request_team_run_cancel(run.org_id, run.id)
                .await
            {
                announce_cancel(&state, run.org_id, &cancelled).await;
            }
            let _ = state
                .store
                .update_team_run(run.id, "failed", None, Some(&error.message))
                .await;
            return Err(error);
        }
    };
    // Listed again so the steps carry `agentName`, like `GET /team-runs/{id}`.
    let steps = state.store.list_team_steps(run.id).await?;
    Ok((StatusCode::CREATED, Json(TeamRunDetail { run, steps })))
}

/// The response for a start request whose idempotency key already names a run.
async fn replay_team_run(
    state: &AppState,
    existing: TeamRun,
    team_id: Uuid,
) -> Result<(StatusCode, Json<TeamRunDetail>), ApiError> {
    if existing.team_id != team_id {
        return Err(ApiError::conflict(
            "this idempotency key was already used for another team run",
        ));
    }
    let steps = state.store.list_team_steps(existing.id).await?;
    Ok((
        StatusCode::OK,
        Json(TeamRunDetail {
            run: existing,
            steps,
        }),
    ))
}

/// Most runs one request may name, so they fit on one page.
const MAX_RUN_IDS: usize = 100;

fn parse_run_ids(ids: &str) -> Result<Vec<Uuid>, ApiError> {
    let refused =
        |message: String| ApiError::validation(vec![ValidationIssue::new("ids", message)]);
    let ids = ids
        .split(',')
        .map(|id| id.trim().parse())
        .collect::<Result<Vec<Uuid>, _>>()
        .map_err(|_| refused("must be run ids separated by commas".into()))?;
    if ids.len() > MAX_RUN_IDS {
        return Err(refused(format!("must name at most {MAX_RUN_IDS} runs")));
    }
    Ok(ids)
}

#[utoipa::path(get, path = "/api/v1/team-runs", tag = "agent-teams", params(TeamRunListQuery), responses((status = 200, body = TeamRunPage)))]
pub async fn list_runs(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<TeamRunListQuery>,
) -> Result<Json<TeamRunPage>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let ids = query.ids.as_deref().map(parse_run_ids).transpose()?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let (mut items, next_cursor, total) = state
        .store
        .list_team_runs_filtered(
            auth.org_id,
            ids.as_deref(),
            query.archived,
            query.team_id,
            query.cursor.as_deref(),
            query.q.as_deref(),
            crate::handlers::limit_i64(query.limit.map(i64::from), 100)?,
            Some(&access.store_access()),
        )
        .await?;
    if query.details == Some(false) {
        for run in &mut items {
            run.output = None;
            if let Some(input) = run.input.as_object_mut() {
                input.remove("definition");
            }
        }
    }
    Ok(Json(TeamRunPage {
        items,
        next_cursor,
        total,
    }))
}

/// The runs of one team, newest first. Same page as `GET /api/v1/team-runs?teamId=`.
#[utoipa::path(
    get, path = "/api/v1/agent-teams/{team_id}/runs", tag = "agent-teams",
    params(("team_id" = Uuid, Path), TeamScopedRunListQuery),
    responses((status = 200, body = TeamRunPage))
)]
pub async fn list_team_runs(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
    Query(query): Query<TeamScopedRunListQuery>,
) -> Result<Json<TeamRunPage>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    require_team_view(&state, &auth, team_id).await?;
    list_runs(
        State(state),
        Extension(auth),
        Query(TeamRunListQuery {
            archived: query.archived,
            team_id: Some(team_id),
            ids: None,
            details: None,
            limit: query.limit,
            cursor: query.cursor,
            q: query.q,
        }),
    )
    .await
}

#[utoipa::path(get, path = "/api/v1/team-runs/{run_id}", tag = "agent-teams", responses((status = 200, body = TeamRunDetail)))]
pub async fn get_run(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
) -> Result<Json<TeamRunDetail>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let run = state.store.get_team_run(auth.org_id, run_id).await?;
    require_team_view(&state, &auth, run.team_id).await?;
    let steps = state.store.list_team_steps(run.id).await?;
    Ok(Json(TeamRunDetail { run, steps }))
}
