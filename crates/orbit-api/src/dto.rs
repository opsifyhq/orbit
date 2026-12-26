use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use orbit_contracts::{HarnessDescriptor, ProviderKind};
use orbit_domain::{AgentDefinition, AgentSpec, HarnessKind};
use orbit_store::{
    Agent, AgentVersion, ConnectionWithConnector, ConnectorRecord, DashboardSummary,
    ExecutionEventRecord, ExecutionRecord, Organization, Provider, Trigger, User,
};

// ---------------------------------------------------------------- pagination

#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct AgentListQuery {
    pub limit: Option<u32>,
    pub cursor: Option<String>,
    /// `draft`, `active`, `paused`, `archived`, or `current` for every agent that is
    /// not archived.
    pub status: Option<String>,
    /// Words that must each appear in the name, description, slug or harness.
    pub q: Option<String>,
    /// An owning access team id, or `none` for agents without one.
    pub team: Option<String>,
    /// `private`, `team` or `org`.
    pub visibility: Option<String>,
    /// Only agents that are not archived and need attention: a run waits for an approval,
    /// or the latest run that is not archived failed or timed out.
    pub attention: Option<bool>,
}

/// The filters of `GET /api/v1/agents/counts`: the list's search, team and visibility.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct AgentCountsQuery {
    pub q: Option<String>,
    /// An owning access team id, or `none`.
    pub team: Option<String>,
    /// `private`, `team` or `org`.
    pub visibility: Option<String>,
}

#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ExecutionListQuery {
    pub limit: Option<u32>,
    pub cursor: Option<String>,
    /// One execution status, or several separated by commas (`failed,timed_out`).
    pub status: Option<String>,
    pub agent_id: Option<Uuid>,
    pub archived: Option<bool>,
    /// Text in the agent's name, the run's own name or the task, whatever the case.
    pub q: Option<String>,
    /// Only runs created at or after this time.
    pub since: Option<chrono::DateTime<chrono::Utc>>,
    /// Only runs created before this time.
    pub until: Option<chrono::DateTime<chrono::Utc>>,
    /// `true`: only runs that wait for a person to decide an action. `false`: only the others.
    pub waiting: Option<bool>,
}

/// Team access overview query. `type` is a shareable resource key from
/// `orbit_store::sharing::SHAREABLE_RESOURCES`; omit it to list every type.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct TeamResourceQuery {
    #[serde(rename = "type")]
    pub resource_type: Option<String>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamRoleCounts {
    pub lead: i64,
    pub member: i64,
    pub viewer: i64,
}

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamResourceCounts {
    pub total: i64,
    pub agents: i64,
    pub skills: i64,
    pub connections: i64,
    pub providers: i64,
    pub worker_profiles: i64,
    pub agent_teams: i64,
    pub triggers: i64,
    pub tool_policies: i64,
    pub env_mappings: i64,
}

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamAccessSummary {
    /// Member counts by team role.
    pub roles: TeamRoleCounts,
    /// Visible resources relevant to this team, grouped by resource type.
    pub resources: TeamResourceCounts,
    /// Team-owned resources with organization visibility (everyone can see them when
    /// strict team isolation is disabled).
    pub org_visible_count: i64,
    /// Whether the caller may change this team's membership.
    pub can_manage_team: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamResourceItem {
    pub id: Uuid,
    pub resource_type: String,
    pub name: String,
    /// Display name of the owning user, or `null` when the resource has no user owner.
    pub owner_name: Option<String>,
    pub owner_team_id: Option<Uuid>,
    /// Whether this team is the resource's owning team.
    pub is_owner_team: bool,
    pub visibility: String,
    /// Effective access for the calling principal: `view`, `use` and/or `manage`.
    pub effective_access: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamResourcesPage {
    pub items: Vec<TeamResourceItem>,
    pub next_cursor: Option<String>,
    pub total: i64,
    pub summary: TeamAccessSummary,
}

#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct TeamRunListQuery {
    pub archived: Option<bool>,
    /// Only runs of this agent team.
    pub team_id: Option<Uuid>,
    /// Only these runs: up to 100 ids, separated by commas. A run that does not exist or
    /// that the caller may not see is left out.
    pub ids: Option<String>,
    /// `false` leaves out what makes a run large: `input.definition` and `output`.
    pub details: Option<bool>,
    /// Newest first; 1 to 200, default 100.
    pub limit: Option<u32>,
    /// Opaque cursor from the previous page.
    pub cursor: Option<String>,
    /// Case-insensitive substring of the task, team name or run status.
    pub q: Option<String>,
}

/// `GET /api/v1/agent-teams/{team_id}/runs`: the list query without `teamId`.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct TeamScopedRunListQuery {
    pub archived: Option<bool>,
    /// Newest first; 1 to 200, default 100.
    pub limit: Option<u32>,
    /// Opaque cursor from the previous page.
    pub cursor: Option<String>,
    /// Case-insensitive substring of the task, team name or run status.
    pub q: Option<String>,
}

/// An agent team, with what the caller may do with it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentTeamView {
    #[serde(flatten)]
    pub team: orbit_store::AgentTeam,
    /// Whether the caller may run this team, and steer its runs and its queue. A viewer of
    /// the access team that owns it may only look. The role's permission is checked apart
    /// from this.
    pub can_use: bool,
    /// Whether the caller may change or delete this team: its owner, a lead of the access
    /// team that owns it, or an Owner or Admin. The role's permission (`settings:write`) is
    /// checked apart from this.
    pub can_manage: bool,
}

/// A worker setup, with what the caller may do with it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerProfileView {
    #[serde(flatten)]
    pub profile: orbit_store::WorkerProfile,
    /// Whether the caller may change, delete, start or stop this setup: its owner, a lead of
    /// the team that owns it, or an Owner or Admin. The role's permission (`settings:write`)
    /// is checked apart from this.
    pub can_manage: bool,
}

impl WorkerProfileView {
    pub fn for_caller(
        profile: orbit_store::WorkerProfile,
        access: &crate::access::AccessScope,
    ) -> Self {
        Self {
            can_manage: access.can_manage(profile.owner_user_id, profile.owner_team_id),
            profile,
        }
    }
}

/// A variable set, with what the caller may do with it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnvMappingView {
    #[serde(flatten)]
    pub mapping: orbit_store::EnvMapping,
    /// Whether the caller may change or delete this set: its owner, a lead of the team that
    /// owns it, or an Owner or Admin. The role's permission (`settings:write`) is checked
    /// apart from this.
    pub can_manage: bool,
}

impl EnvMappingView {
    pub fn for_caller(
        mapping: orbit_store::EnvMapping,
        access: &crate::access::AccessScope,
    ) -> Self {
        Self {
            can_manage: access.can_manage(mapping.owner_user_id, mapping.owner_team_id),
            mapping,
        }
    }
}

impl AgentTeamView {
    pub fn for_caller(team: orbit_store::AgentTeam, access: &crate::access::AccessScope) -> Self {
        Self {
            can_use: access.can_use(team.owner_user_id, team.owner_team_id, &team.visibility),
            can_manage: access.can_manage(team.owner_user_id, team.owner_team_id),
            team,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamRunPage {
    pub items: Vec<orbit_store::TeamRun>,
    pub next_cursor: Option<String>,
    pub total: i64,
}

#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct EventListQuery {
    pub after_seq: Option<i64>,
    pub limit: Option<u32>,
    /// Comma-separated event kinds (`status`, `log`, `tool_call`, `output`, `error`, `metric`).
    pub kind: Option<String>,
    /// Case-insensitive substring of a tool, capability, connector or connection identifier.
    pub tool: Option<String>,
    /// Case-insensitive substring of the event message or tool/action identifiers.
    pub q: Option<String>,
}

/// Query of the execution event stream. It sends every event kind; the list filters
/// (`kind`, `tool`, `q`, `limit`) do not apply to it.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct EventStreamQuery {
    /// Replay events after this sequence number. A `Last-Event-ID` header is used when
    /// it is absent; without either the stream starts at the first event.
    pub after_seq: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditListQuery {
    pub limit: Option<u32>,
    /// Cursor: only rows older than this id (the previous page's `nextCursor`).
    pub before_id: Option<i64>,
    /// Exact action, for example `agent.deleted`.
    pub action: Option<String>,
    /// Action family: the part before the first dot, for example `agent` or `team_run`.
    pub area: Option<String>,
    /// Part of the email address of the person who acted.
    pub actor: Option<String>,
    /// Only entries recorded at or after this time.
    pub since: Option<chrono::DateTime<chrono::Utc>>,
    /// Only entries recorded before this time.
    pub until: Option<chrono::DateTime<chrono::Utc>>,
}

// ------------------------------------------------------------------- agents

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSummary {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub status: String,
    pub current_version: i32,
    pub labels: serde_json::Value,
    #[schema(value_type = Option<String>)]
    pub harness: Option<HarnessKind>,
    pub autonomy_level: Option<u8>,
    pub model: Option<String>,
    pub connector_count: usize,
    /// The effects beyond reading that its allowed capabilities have: `write`,
    /// `external_side_effect`. Below autonomy level 3 the platform refuses them.
    pub write_effects: Vec<&'static str>,
    /// Owning access team, when the agent is team-owned.
    pub owner_team_id: Option<Uuid>,
    /// `private`, `team` or `org`.
    pub visibility: String,
    /// Whether the caller may run this agent. A viewer of the team that owns it may only
    /// look. The role's permission (`executions:create`) is checked apart from this.
    pub can_use: bool,
    /// Slugs of the skills in the current version, so a skill can show which agents use it.
    pub skills: Vec<String>,
    /// Command-line tools the current version requires itself (ADR 0018); its skills'
    /// requirements come on the skills.
    pub required_tools: Vec<String>,
    /// What the agent is doing. Set by `GET /api/v1/agents`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<AgentActivityView>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// An agent's latest run, runs in flight and next schedule.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentActivityView {
    /// The latest execution that is not archived.
    pub last_run: Option<AgentLastRun>,
    /// Executions queued, dispatched or running, without those that wait for a person.
    pub running: i64,
    /// Executions waiting for an approval.
    pub awaiting_approval: i64,
    /// When an enabled schedule fires next; only for an active agent.
    pub next_trigger_at: Option<DateTime<Utc>>,
    /// A run waits for an approval, or the latest run failed or timed out. The same rule
    /// as the `attention` filter.
    pub needs_attention: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentLastRun {
    pub id: Uuid,
    pub status: String,
    /// It waits for a person. A worker keeps the run `running` meanwhile, so the status
    /// does not say it.
    pub waiting_for_approval: bool,
    /// When it finished, or started, or was queued.
    pub at: DateTime<Utc>,
}

impl From<&orbit_store::AgentActivity> for AgentActivityView {
    fn from(activity: &orbit_store::AgentActivity) -> Self {
        Self {
            last_run: match (
                activity.last_execution_id,
                &activity.last_status,
                activity.last_at,
            ) {
                (Some(id), Some(status), Some(at)) => Some(AgentLastRun {
                    id,
                    status: status.clone(),
                    waiting_for_approval: activity.last_waits,
                    at,
                }),
                _ => None,
            },
            running: activity.running,
            awaiting_approval: activity.awaiting_approval,
            next_trigger_at: activity.next_trigger_at,
            needs_attention: activity.needs_attention(),
        }
    }
}

fn write_effects(spec: &AgentSpec) -> Vec<&'static str> {
    use orbit_domain::CapabilityEffect::{ExternalSideEffect, Write};
    static MANIFESTS: std::sync::LazyLock<Vec<orbit_contracts::ConnectorManifest>> =
        std::sync::LazyLock::new(crate::connectors::builtin_manifests);
    [Write, ExternalSideEffect]
        .into_iter()
        .filter(|effect| {
            spec.connectors.iter().any(|binding| {
                MANIFESTS
                    .iter()
                    .filter(|manifest| manifest.slug == binding.connector)
                    .flat_map(|manifest| &manifest.capabilities)
                    .any(|known| {
                        known.effect == *effect && binding.capabilities.contains(&known.id)
                    })
            })
        })
        .map(|effect| effect.as_str())
        .collect()
}

impl AgentSummary {
    pub fn from_parts(
        agent: &Agent,
        spec: Option<&AgentSpec>,
        access: &crate::access::AccessScope,
    ) -> Self {
        Self {
            id: agent.id,
            slug: agent.slug.clone(),
            name: agent.name.clone(),
            description: agent.description.clone(),
            status: agent.status.clone(),
            current_version: agent.current_version,
            labels: agent.labels.clone(),
            harness: spec.and_then(|s| s.harness.as_ref().map(|harness| harness.kind)),
            autonomy_level: spec.map(|s| s.autonomy.level),
            model: spec.and_then(|s| s.model.model.clone().or_else(|| s.model.provider.clone())),
            connector_count: spec.map(|s| s.connectors.len()).unwrap_or(0),
            write_effects: spec.map(write_effects).unwrap_or_default(),
            owner_team_id: agent.owner_team_id,
            visibility: agent.visibility.clone(),
            can_use: access.can_use(agent.owner_user_id, agent.owner_team_id, &agent.visibility),
            skills: spec.map(|s| s.skills.clone()).unwrap_or_default(),
            required_tools: spec.map(|s| s.required_tools.clone()).unwrap_or_default(),
            activity: None,
            created_at: agent.created_at,
            updated_at: agent.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentDetail {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub status: String,
    pub current_version: i32,
    pub labels: serde_json::Value,
    pub spec: AgentSpec,
    pub definition_yaml: String,
    pub version_id: Uuid,
    pub version_created_at: DateTime<Utc>,
    pub triggers: Vec<TriggerView>,
    pub a2a_enabled: bool,
    pub recent_executions: Vec<ExecutionRecord>,
    /// Whether the caller may change, pause, archive or delete this agent: its owner, a
    /// lead of the team that owns it, or an Owner or Admin. The role's permission
    /// (`agents:write`) is checked apart from this.
    pub can_manage: bool,
    /// Whether the caller may run this agent and propose a change to it. A viewer of the team
    /// that owns it may only look. The role's permission is checked apart from this.
    pub can_use: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentPage {
    pub items: Vec<AgentSummary>,
    pub next_cursor: Option<String>,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentVersionView {
    pub id: Uuid,
    pub version: i32,
    pub checksum: String,
    pub spec: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

impl From<AgentVersion> for AgentVersionView {
    fn from(version: AgentVersion) -> Self {
        Self {
            id: version.id,
            version: version.version,
            checksum: version.checksum,
            spec: version.spec,
            created_at: version.created_at,
        }
    }
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAgentRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub labels: Option<serde_json::Value>,
    /// A new full definition; creates a new immutable version when the spec changed.
    #[serde(default)]
    pub definition: Option<AgentDefinition>,
    /// The agent version this edit started from. When given and the agent has a newer
    /// version by now, the update is refused with 409 instead of overwriting it.
    #[serde(default)]
    pub expected_version: Option<i32>,
    /// The agent's `updatedAt` as the client read it. A change of its
    /// name, description or labels makes no version. When it changed since, the update is refused with 409 instead of overwriting the other change.
    #[serde(default)]
    pub expected_updated_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------- executions

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateExecutionRequest {
    /// The task or message for the agent.
    pub task: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
    /// Client-generated key for this execution, at most 200 bytes (a longer key is a
    /// 422). The `Idempotency-Key` header takes precedence.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Skills to materialize for this execution, in addition to the agent spec.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Harness for this execution. `harnessOverride` is accepted as a legacy alias.
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub harness_override: Option<String>,
    /// Where this run may execute: `auto` (any matching worker), `local`, `docker` or
    /// `kubernetes`. Overrides the placement stored on the agent for this run only.
    #[serde(default)]
    pub placement: Option<String>,
    /// Resume a harness session. A2A uses this from its persisted context mapping; normal
    /// callers should leave it unset.
    #[serde(default)]
    pub session_ref: Option<String>,
    /// The earlier execution of this agent that this one follows up on. Kept with the run
    /// as `input.continues`, so the two stay linked whatever session the harness uses.
    #[serde(default)]
    pub continues: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionPage {
    pub items: Vec<ExecutionRecord>,
    pub next_cursor: Option<String>,
    pub total: i64,
}

/// One execution, with what the caller may do with it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionView {
    #[serde(flatten)]
    pub execution: ExecutionRecord,
    /// Whether the caller may use the agent that ran, which cancelling this execution,
    /// following up on it and running it again all need. A viewer of the team that owns the
    /// agent may only look. The role's permission and whether the agent can run now are
    /// checked apart from this.
    pub can_use: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionEventPage {
    pub items: Vec<ExecutionEventRecord>,
}

// ------------------------------------------------------------------ catalog

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HarnessView {
    pub id: Uuid,
    #[schema(value_type = String)]
    pub kind: HarnessKind,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub implementation_status: String,
    pub capabilities: serde_json::Value,
    pub descriptor: HarnessDescriptor,
    pub config: serde_json::Value,
    pub health: HarnessHealthView,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HarnessHealthView {
    /// `healthy` while at least one live worker (heartbeat in the last 60 s, valid
    /// token) serves the harness, otherwise `no_workers`.
    pub status: String,
    pub message: Option<String>,
    pub reported_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateProviderRequest {
    pub name: String,
    #[serde(rename = "kind")]
    pub kind: String,
    pub config: serde_json::Value,
    /// Raw credential, encrypted at rest. Never returned by the API.
    #[serde(default)]
    pub credential: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProviderRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub config: Option<serde_json::Value>,
    #[serde(default)]
    pub credential: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    /// The provider's `updatedAt` as the client read it. When it changed since, the
    /// update is refused with 409 instead of overwriting the other change.
    #[serde(default)]
    pub expected_updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub config: serde_json::Value,
    pub enabled: bool,
    pub has_credential: bool,
    pub capabilities: serde_json::Value,
    pub owner_team_id: Option<Uuid>,
    pub visibility: String,
    /// The last connection test, or `null` when the provider was never tested or its base
    /// URL or credential changed since.
    pub last_test: Option<ProviderLastTest>,
    /// Whether the caller may change or delete this provider: its owner, a lead of the team
    /// that owns it, or an Owner or Admin. The role's permission (`providers:write`) is
    /// checked apart from this.
    pub can_manage: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The outcome of a provider's last connection test.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderLastTest {
    pub at: DateTime<Utc>,
    pub ok: bool,
    pub latency_ms: u64,
    /// Models the endpoint listed.
    pub model_count: u32,
    pub error: Option<String>,
}

/// What still uses a provider.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsage {
    /// Labels such as "agent Triage" or "worker setup ci", sorted.
    pub used_by: Vec<String>,
    /// The list is cut off: more records use the provider than are named.
    pub truncated: bool,
}

/// Options of `POST /providers/{id}/test`.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ProviderTestQuery {
    /// `false` only reports what the endpoint lists. By default the listed models replace
    /// the provider's stored catalog.
    pub save_models: Option<bool>,
}

impl ProviderView {
    /// The view of a provider for one caller.
    pub fn for_caller(provider: Provider, access: &crate::access::AccessScope) -> Self {
        let can_manage = access.can_manage(provider.owner_user_id, provider.owner_team_id);
        let capabilities = provider
            .config
            .get("compat")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        Self {
            id: provider.id,
            name: provider.name,
            kind: provider.kind,
            config: provider.config,
            enabled: provider.enabled,
            has_credential: provider.secret_ref.is_some(),
            capabilities,
            owner_team_id: provider.owner_team_id,
            visibility: provider.visibility,
            last_test: provider.last_test_at.map(|at| ProviderLastTest {
                at,
                ok: provider.last_test_ok.unwrap_or(false),
                latency_ms: provider.last_test_latency_ms.unwrap_or(0).max(0) as u64,
                model_count: provider.last_test_model_count.unwrap_or(0).max(0) as u32,
                error: provider.last_test_error,
            }),
            can_manage,
            created_at: provider.created_at,
            updated_at: provider.updated_at,
        }
    }
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProbeProviderRequest {
    #[serde(rename = "kind")]
    pub kind: String,
    pub config: serde_json::Value,
    #[serde(default)]
    pub credential: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderProbeResponse {
    pub ok: bool,
    pub latency_ms: u64,
    pub models: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorView {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub auth: serde_json::Value,
    pub capabilities: serde_json::Value,
    pub config_schema: serde_json::Value,
    pub webhooks: bool,
    pub builtin: bool,
    pub docs_url: Option<String>,
    /// Agents can call this connector's capabilities as tools through the worker's tool
    /// broker. When false a connection can still be created, tested and passed to a worker
    /// through an environment mapping, but no agent tool uses it.
    pub agent_tools: bool,
}

impl From<ConnectorRecord> for ConnectorView {
    fn from(record: ConnectorRecord) -> Self {
        let agent_tools =
            record.builtin && orbit_contracts::BROKER_CONNECTORS.contains(&record.slug.as_str());
        Self {
            id: record.id,
            slug: record.slug,
            name: record.name,
            version: record.version,
            description: record.description,
            auth: record.auth,
            capabilities: record.capabilities,
            config_schema: record.config_schema,
            webhooks: record.webhooks,
            agent_tools,
            builtin: record.builtin,
            docs_url: record.docs_url,
        }
    }
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateConnectionRequest {
    pub connector_slug: String,
    pub name: String,
    /// Raw credential (API token, bot token, …). Encrypted at rest.
    #[serde(default)]
    pub credential: Option<String>,
    #[serde(default)]
    pub config: serde_json::Value,
    #[serde(default)]
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateConnectionRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub config: Option<serde_json::Value>,
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    /// Replacement credential. Omit to keep the current secret.
    #[serde(default)]
    pub credential: Option<String>,
    /// The connection's `updatedAt` as the client read it. When it changed since, the
    /// update is refused with 409 instead of overwriting the other change.
    #[serde(default)]
    pub expected_updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionView {
    pub id: Uuid,
    pub name: String,
    pub status: String,
    pub connector_slug: String,
    pub connector_name: String,
    pub config: serde_json::Value,
    pub scopes: Vec<String>,
    pub has_credential: bool,
    pub last_checked_at: Option<DateTime<Utc>>,
    /// Why the last test failed, when it did. Cleared by a passing test.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_check_message: Option<String>,
    pub owner_team_id: Option<Uuid>,
    pub visibility: String,
    /// Whether the caller may change or delete this connection: its owner, a lead of the
    /// team that owns it, or an Owner or Admin. The role's permission
    /// (`connections:write`) is checked apart from this.
    pub can_manage: bool,
    /// Whether the caller may test this connection and give it to an agent. A viewer of the
    /// team that owns it may only look. The role's permission is checked apart from this.
    pub can_use: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ConnectionView {
    /// The view of a connection for one caller.
    pub fn for_caller(row: ConnectionWithConnector, access: &crate::access::AccessScope) -> Self {
        let can_manage =
            access.can_manage(row.connection.owner_user_id, row.connection.owner_team_id);
        let can_use = access.can_use(
            row.connection.owner_user_id,
            row.connection.owner_team_id,
            &row.connection.visibility,
        );
        Self {
            can_manage,
            can_use,
            id: row.connection.id,
            name: row.connection.name,
            status: row.connection.status,
            connector_slug: row.connector_slug,
            connector_name: row.connector_name,
            config: row.connection.config,
            scopes: row.connection.scopes,
            has_credential: row.connection.credential_ref.is_some(),
            last_checked_at: row.connection.last_checked_at,
            last_check_message: row.connection.last_check_message,
            owner_team_id: row.connection.owner_team_id,
            visibility: row.connection.visibility,
            created_at: row.connection.created_at,
            updated_at: row.connection.updated_at,
        }
    }
}

/// A skill, with what the caller may do with it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkillView {
    #[serde(flatten)]
    pub skill: orbit_store::Skill,
    /// Whether the caller may change or delete this skill: its owner, a lead of the team
    /// that owns it, or an Owner or Admin. The role's permission (`agents:write`) is
    /// checked apart from this.
    pub can_manage: bool,
    /// Whether the caller may give this skill to an agent and propose a change to it. A
    /// viewer of the team that owns it may only look. The role's permission is checked
    /// apart from this.
    pub can_use: bool,
}

/// One record that uses a connection.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionUser {
    /// `agent`, `agent_team`, `environment`, `worker_profile` or `responsibility`.
    pub kind: String,
    pub id: Uuid,
    pub name: String,
    /// For an agent: what its current version asks for through this connection. The
    /// connection's own list decides what of it the agent gets. Empty for other kinds.
    pub capabilities: Vec<String>,
}

/// What uses one connection. Only connections the caller can view are listed, and only
/// users the caller can view are named; `hidden` counts the rest, which still block a delete.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionUsage {
    pub connection_id: Uuid,
    pub used_by: Vec<ConnectionUser>,
    pub hidden: usize,
}

// ----------------------------------------------------------------- triggers

/// A trigger, with what the caller may do with it. The role's permission
/// (`triggers:write`) is checked apart from both answers.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TriggerView {
    #[serde(flatten)]
    pub trigger: Trigger,
    /// Whether the caller may pause or delete it: whoever manages the trigger, or the
    /// agent or team it runs.
    pub can_pause: bool,
    /// Whether the caller may turn it on. A trigger that a person owns fires as that
    /// person, so managing only the agent or team it runs is not enough.
    pub can_resume: bool,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateTriggerRequest {
    #[serde(default)]
    pub agent_id: Option<Uuid>,
    /// A team trigger when set. Exactly one of agentId/teamId is required.
    #[serde(default)]
    pub team_id: Option<Uuid>,
    pub kind: String,
    /// Optional harness for executions fired by this trigger.
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub config: serde_json::Value,
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// Only `enabled` can be changed; a trigger's kind and config are fixed. Other fields are
/// refused instead of being ignored with a 200.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateTriggerRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
}

// ------------------------------------------------------------------ account

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeResponse {
    pub user: User,
    pub organization: Organization,
    pub permissions: Vec<String>,
    pub auth_method: String,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MetaFeatures {
    pub harness_execution: bool,
    pub connectors_invocation: bool,
    pub approvals: bool,
    pub scheduled_triggers: bool,
    pub webhook_triggers: bool,
    pub oidc: bool,
    pub api_tokens: bool,
    /// A worker launcher is configured, so `POST …/worker-profiles/{id}/launch` can start
    /// workers. It says the launcher is set up, not that it answers right now. False
    /// means workers are started by hand from a setup's bootstrap output.
    pub worker_launcher: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MetaResponse {
    pub version: String,
    pub api_version: String,
    pub environment: String,
    pub auth: serde_json::Value,
    pub events_driver: String,
    pub features: MetaFeatures,
    /// Where the worker launcher starts workers, `docker` or `kubernetes`. Null without a
    /// launcher, or when the installation does not say (`ORBIT_LAUNCHER_TARGET`).
    pub launcher_target: Option<String>,
    /// What an anonymous caller may know about the license. Customer, license id, limits
    /// and dates are only in the authenticated `GET /api/v1/license` (#449).
    pub license: PublicLicense,
    /// Route of the embedded documentation index (authenticated).
    pub docs_url: String,
}

/// The license summary served without authentication by `GET /api/v1/meta`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicLicense {
    /// `community`, `enterprise`, …
    pub tier: String,
    /// False for community, invalid or fully expired licenses.
    pub valid: bool,
    /// Licensed features this release ships.
    pub available_features: Vec<String>,
}

impl From<&orbit_security::LicenseStatus> for PublicLicense {
    fn from(status: &orbit_security::LicenseStatus) -> Self {
        Self {
            tier: status.tier.clone(),
            valid: status.valid,
            available_features: status.available_features.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardResponse {
    pub summary: DashboardSummary,
    pub usage: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateApiTokenRequest {
    pub name: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Lifetime in days, 1 to 3650. Leave it out for a token that does not expire.
    #[serde(default)]
    pub expires_in_days: Option<i64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatedApiToken {
    pub id: Uuid,
    pub name: String,
    /// Plaintext token, shown exactly once.
    pub token: String,
    pub token_prefix: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

/// Helper used by handlers to build the effective provider kind.
pub fn parse_provider_kind(value: &str) -> Result<ProviderKind, String> {
    ProviderKind::parse(value).ok_or_else(|| {
        format!("unknown provider kind '{value}'; expected openai_compatible, anthropic or harness_managed")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_effects_name_what_the_allowed_capabilities_can_change() {
        let effects = |connectors: serde_json::Value| {
            let spec: AgentSpec = serde_json::from_value(serde_json::json!({
                "instructions": { "system": "x" },
                "connectors": connectors,
            }))
            .unwrap();
            write_effects(&spec)
        };
        let github = |capabilities: &[&str]| serde_json::json!([{ "connector": "github", "capabilities": capabilities }]);
        assert!(effects(serde_json::json!([])).is_empty());
        assert!(effects(github(&["issues.list"])).is_empty());
        assert!(effects(github(&["no.such.capability"])).is_empty());
        assert_eq!(
            effects(github(&["issues.list", "issues.comment"])),
            ["write"]
        );
        assert_eq!(
            effects(serde_json::json!([
                { "connector": "x", "capabilities": ["posts.create"] },
                { "connector": "github", "capabilities": ["issues.comment"] },
            ])),
            ["write", "external_side_effect"]
        );
    }
}
