use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Organization {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub mode: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: Uuid,
    pub org_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub role: String,
    pub status: String,
    pub oidc_issuer: Option<String>,
    pub oidc_subject: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct ApiTokenRecord {
    pub id: Uuid,
    pub org_id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub token_prefix: String,
    pub token_hash: String,
    /// Read with the token where a view of it is made; empty otherwise.
    #[sqlx(default)]
    pub user_email: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// An API token with what a request needs to know of the person it acts as.
#[derive(Debug, Clone, FromRow)]
pub struct ApiTokenOwner {
    #[sqlx(flatten)]
    pub token: ApiTokenRecord,
    pub user_role: String,
    pub user_status: String,
    pub user_display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiTokenView {
    pub id: Uuid,
    /// Whose token it is: it acts as this person.
    pub user_id: Uuid,
    pub user_email: String,
    pub name: String,
    pub token_prefix: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

impl From<ApiTokenRecord> for ApiTokenView {
    fn from(record: ApiTokenRecord) -> Self {
        Self {
            id: record.id,
            user_id: record.user_id,
            user_email: record.user_email,
            name: record.name,
            token_prefix: record.token_prefix,
            scopes: record.scopes,
            expires_at: record.expires_at,
            last_used_at: record.last_used_at,
            revoked_at: record.revoked_at,
            created_at: record.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    pub id: Uuid,
    pub org_id: Uuid,
    #[sqlx(default)]
    pub owner_user_id: Option<Uuid>,
    #[sqlx(default)]
    pub owner_team_id: Option<Uuid>,
    #[sqlx(default)]
    pub visibility: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub status: String,
    pub current_version: i32,
    pub labels: serde_json::Value,
    #[sqlx(default)]
    pub a2a_enabled: bool,
    pub created_by: Option<Uuid>,
    pub archived_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct AgentWithSpec {
    #[sqlx(flatten)]
    pub agent: Agent,
    pub spec: Option<serde_json::Value>,
}

/// What an agent is doing, for the Agents list (`Store::agent_activity`).
#[derive(Debug, Clone, FromRow)]
pub struct AgentActivity {
    pub agent_id: Uuid,
    /// The latest execution that is not archived.
    pub last_execution_id: Option<Uuid>,
    pub last_status: Option<String>,
    /// The latest run waits for a person, whatever its status says.
    pub last_waits: bool,
    /// When it finished, or started, or was queued.
    pub last_at: Option<DateTime<Utc>>,
    /// Executions queued, dispatched or running, without those that wait for a person.
    pub running: i64,
    /// Executions paused until a person decides an action.
    pub awaiting_approval: i64,
    /// The next enabled schedule, for an active agent.
    pub next_trigger_at: Option<DateTime<Utc>>,
}

impl AgentActivity {
    /// The same rule as the `attention` list filter: a run waits for an approval, or the
    /// latest run failed or timed out.
    pub fn needs_attention(&self) -> bool {
        self.awaiting_approval > 0
            || matches!(self.last_status.as_deref(), Some("failed" | "timed_out"))
    }
}

/// Agents per status under the list's other filters (`Store::count_agents`).
#[derive(Debug, Clone, Default, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentCounts {
    pub draft: i64,
    pub active: i64,
    pub paused: i64,
    pub archived: i64,
    /// Agents that are not archived and need attention: a run waits for an approval, or
    /// the latest run failed or timed out.
    pub attention: i64,
}

#[derive(Debug, Clone, FromRow)]
pub struct ConnectionWithConnector {
    #[sqlx(flatten)]
    pub connection: Connection,
    pub connector_slug: String,
    pub connector_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentVersion {
    pub id: Uuid,
    pub org_id: Uuid,
    pub agent_id: Uuid,
    pub version: i32,
    pub spec: serde_json::Value,
    pub definition_yaml: String,
    pub checksum: String,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HarnessRecord {
    pub id: Uuid,
    pub org_id: Option<Uuid>,
    pub kind: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub implementation_status: String,
    pub capabilities: serde_json::Value,
    pub config: serde_json::Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: Uuid,
    pub org_id: Uuid,
    #[sqlx(default)]
    pub owner_user_id: Option<Uuid>,
    #[sqlx(default)]
    pub owner_team_id: Option<Uuid>,
    #[sqlx(default)]
    pub visibility: String,
    pub name: String,
    pub kind: String,
    pub config: serde_json::Value,
    #[serde(skip_serializing)]
    pub secret_ref: Option<String>,
    pub enabled: bool,
    /// When the provider was last tested; `null` when never, or since its base URL or
    /// credential changed.
    #[sqlx(default)]
    #[serde(default)]
    pub last_test_at: Option<DateTime<Utc>>,
    #[sqlx(default)]
    #[serde(default)]
    pub last_test_ok: Option<bool>,
    #[sqlx(default)]
    #[serde(default)]
    pub last_test_latency_ms: Option<i64>,
    #[sqlx(default)]
    #[serde(default)]
    pub last_test_model_count: Option<i32>,
    #[sqlx(default)]
    #[serde(default)]
    pub last_test_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorRecord {
    pub id: Uuid,
    pub org_id: Option<Uuid>,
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
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: Uuid,
    pub org_id: Uuid,
    #[sqlx(default)]
    pub owner_user_id: Option<Uuid>,
    #[sqlx(default)]
    pub owner_team_id: Option<Uuid>,
    #[sqlx(default)]
    pub visibility: String,
    pub connector_id: Uuid,
    pub name: String,
    pub status: String,
    #[serde(skip_serializing)]
    pub credential_ref: Option<String>,
    pub config: serde_json::Value,
    pub scopes: Vec<String>,
    pub created_by: Option<Uuid>,
    pub last_checked_at: Option<DateTime<Utc>>,
    /// Why the last test failed; `null` after a passing test. Shown in the Connectors list.
    #[sqlx(default)]
    #[serde(skip_serializing)]
    pub last_check_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Connection {
    /// Whether agents may use this connection.
    ///
    /// `expired` and `revoked` are refusals. `error` only records that the last
    /// connection test failed: the test runs from the control plane, which may not reach
    /// what the workers reach (an internal GitLab, say), and a single failed check must
    /// not take every agent that depends on the connection offline. A credential that is
    /// really wrong still fails, with the service's own error, when it is used.
    pub fn is_usable(&self) -> bool {
        matches!(self.status.as_str(), "active" | "error")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Trigger {
    pub id: Uuid,
    pub org_id: Uuid,
    #[sqlx(default)]
    pub owner_user_id: Option<Uuid>,
    #[sqlx(default)]
    pub owner_team_id: Option<Uuid>,
    #[sqlx(default)]
    pub visibility: String,
    pub agent_id: Option<Uuid>,
    #[sqlx(default)]
    pub agent_team_id: Option<Uuid>,
    /// Part of its agent's or team's definition, which creates and removes it.
    #[sqlx(default)]
    #[serde(skip)]
    pub managed: bool,
    pub kind: String,
    #[sqlx(default)]
    pub harness_kind: Option<String>,
    pub enabled: bool,
    pub config: serde_json::Value,
    pub last_fired_at: Option<DateTime<Utc>>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The latest run it started: an execution, or a team run for a team's schedule. Filled
    /// by the trigger lists.
    #[sqlx(default)]
    #[serde(default)]
    pub last_run_id: Option<Uuid>,
    /// The occurrence that started it. `lastFiredAt` also moves when one is skipped.
    #[sqlx(default)]
    #[serde(default)]
    pub last_run_at: Option<DateTime<Utc>>,
    #[sqlx(default)]
    #[serde(default)]
    pub last_run_status: Option<String>,
    /// That run waits for a person to decide an action.
    #[sqlx(default)]
    #[serde(default)]
    pub last_run_waiting_for_approval: bool,
}

/// A standing duty that somebody owns (#738).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Responsibility {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    /// `active`, `paused` or `retired`. Retired is final.
    pub state: String,
    pub current_version: i32,
    pub owner_user_id: Uuid,
    /// When the next occurrence is due. Absent while paused, when retired, and for a
    /// responsibility that does not occur on a schedule.
    pub next_occurrence_at: Option<DateTime<Utc>>,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub retired_at: Option<DateTime<Utc>>,
}

/// One version of a responsibility. Never changed after it was written.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResponsibilityVersion {
    pub responsibility_id: Uuid,
    pub version: i32,
    /// `orbit_contracts::responsibility::ResponsibilitySpec`.
    #[schema(value_type = Object)]
    pub spec: serde_json::Value,
    pub digest: String,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// One occurrence of a responsibility and the version it froze.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResponsibilityOccurrence {
    pub responsibility_id: Uuid,
    /// The version that was current when the occurrence was claimed.
    pub version: i32,
    pub scheduled_at: DateTime<Utc>,
    /// `started`, `skipped` or `failed`; absent while it waits.
    pub outcome: Option<String>,
    pub reason: Option<String>,
    /// Always absent. An occurrence admits work, which starts its run later: find the run
    /// through the work items of the responsibility.
    pub run_id: Option<Uuid>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// One unit of work, whatever started it (#739).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkItem {
    pub id: Uuid,
    pub org_id: Uuid,
    /// What started it, without the occurrence (`cadence:<responsibility>`, …).
    pub source: String,
    /// What it is about, as a digest: a rename is the same resource.
    pub resource: String,
    /// Which time, delivery or request within the source.
    pub occurrence: String,
    pub one_open_per_resource: bool,
    #[schema(value_type = Object)]
    pub source_ref: serde_json::Value,
    #[schema(value_type = Object)]
    pub subject: serde_json::Value,
    pub title: String,
    pub owner_user_id: Option<Uuid>,
    pub responsibility_id: Option<Uuid>,
    pub responsibility_version: Option<i32>,
    /// What was asked, for work somebody asked for once: the frozen task request.
    /// Absent for work of a responsibility.
    #[schema(value_type = Option<Object>)]
    pub request: Option<serde_json::Value>,
    pub request_digest: Option<String>,
    /// The item of a team's queue this is the record of. The queue runs such work;
    /// the ledger's dispatcher never takes it (ADR 0026).
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_item_id: Option<Uuid>,
    /// `queued`, `blocked`, `active`, `waiting`, `settled` or `uncertain`.
    pub state: String,
    /// `completed`, `failed`, `cancelled` or `refused`; present when settled.
    pub outcome: Option<String>,
    pub reason: Option<String>,
    pub attempts: i32,
    pub max_attempts: i32,
    pub cancel_requested: bool,
    /// The fence: grows with every change of holder.
    pub generation: i64,
    pub holder: Option<String>,
    pub lease_until: Option<DateTime<Utc>>,
    pub next_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub settled_at: Option<DateTime<Utc>>,
}

/// Whether one attempt met its work contract (ADR 0028). Written once, with the
/// attempt's end, and never changed.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkDecision {
    pub work_id: Uuid,
    /// The attempt it decided (`WorkAttempt::seq`).
    pub attempt_seq: i32,
    pub version: i16,
    /// `completed`, `not_completed`, `uncertain` or `unsupported`.
    pub outcome: String,
    pub reason: String,
    /// The evaluators it used, each with its version in the name.
    pub evaluators: Vec<String>,
    /// The whole decision: what it is bound to, each requirement's state and reason,
    /// the facts it accepted and those it set aside. No credentials, no agent output.
    #[schema(value_type = Object)]
    pub decision: serde_json::Value,
    pub decided_at: DateTime<Utc>,
}

/// One attempt at a piece of work.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkAttempt {
    pub work_id: Uuid,
    pub seq: i32,
    pub generation: i64,
    pub holder: String,
    /// Set once the attempt started something.
    pub started_at: Option<DateTime<Utc>>,
    pub execution_id: Option<Uuid>,
    pub team_run_id: Option<Uuid>,
    /// `succeeded`, `failed`, `stopped`, `effect_unknown`, `lease_lost` or `put_down`;
    /// absent while it is in flight.
    pub result: Option<String>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
}

/// One transition of a piece of work. Never changed.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkTransition {
    pub work_id: Uuid,
    pub seq: i32,
    /// Absent for the admission.
    pub from_state: Option<String>,
    pub to_state: String,
    pub event: String,
    pub reason: Option<String>,
    pub generation: i64,
    pub actor: Option<String>,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionRecord {
    pub id: Uuid,
    pub org_id: Uuid,
    pub agent_id: Uuid,
    pub agent_version_id: Uuid,
    pub agent_name: String,
    pub harness_kind: String,
    pub trigger_id: Option<Uuid>,
    pub trigger_source: String,
    pub placement: String,
    pub status: String,
    pub session_ref: Option<String>,
    pub input: serde_json::Value,
    #[sqlx(default)]
    pub skills: Vec<String>,
    /// Tools a worker must have reported to claim this run: the agent version's and its
    /// skills' requirements when the run was created (ADR 0018).
    #[sqlx(default)]
    #[serde(default)]
    pub required_tools: Vec<String>,
    /// What a worker must have declared to claim this run, as `host:guarantee`
    /// entries: the worker-owed part of the run's completion policy (ADR 0020, #703).
    /// Empty for work without a policy.
    #[sqlx(default)]
    #[serde(default)]
    pub required_guarantees: Vec<String>,
    /// The declaration of the worker that took the run, as the control plane credited
    /// it at that moment. Absent until a worker takes it, and for older runs.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub worker_guarantees: Option<serde_json::Value>,
    pub output: Option<serde_json::Value>,
    pub error: Option<serde_json::Value>,
    pub usage: serde_json::Value,
    pub timeout_seconds: i32,
    pub idempotency_key: Option<String>,
    pub requested_by: Option<Uuid>,
    pub worker_id: Option<String>,
    #[sqlx(default)]
    pub worker_version: Option<String>,
    #[sqlx(default)]
    pub last_execution_heartbeat_at: Option<DateTime<Utc>>,
    #[sqlx(default)]
    pub execution_lease_until: Option<DateTime<Utc>>,
    #[sqlx(default)]
    pub worker_boot_id: Option<Uuid>,
    #[sqlx(default)]
    pub worker_boot_started_at: Option<DateTime<Utc>>,
    #[sqlx(default)]
    pub team_run_id: Option<Uuid>,
    #[sqlx(default)]
    pub team_step_index: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    #[sqlx(default)]
    pub running_started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
    /// An action of this run waits for a person. A worker keeps the run `running` while
    /// it waits, so the status does not say it. Set by the executions list, the Overview's
    /// recent runs and one execution read through the API; other reads leave it false.
    /// It carries nothing about the action itself.
    #[sqlx(default)]
    #[serde(default)]
    pub waiting_for_approval: bool,
    /// An action the run asked for was refused, failed, rejected or not answered in time.
    /// Set when the run ends; the run itself can still have succeeded. A failed call that
    /// was tried again and then worked does not count.
    #[sqlx(default)]
    #[serde(default)]
    pub action_not_done: bool,
    /// A write of this run got no usable answer, so it may have been applied. The target
    /// has to be checked before the run is repeated.
    #[sqlx(default)]
    #[serde(default)]
    pub action_unknown: bool,
    /// The number of the agent version it ran with. Set by the executions list and one
    /// execution read through the API.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<i32>,
    /// Who started it, when a person or their API token did. Set by the
    /// executions list and one execution read.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_by_email: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionEventRecord {
    pub id: i64,
    pub org_id: Uuid,
    pub execution_id: Uuid,
    pub seq: i64,
    pub kind: String,
    pub level: String,
    pub message: String,
    pub data: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogRecord {
    pub id: i64,
    pub org_id: Uuid,
    pub actor_type: String,
    pub actor_id: Option<Uuid>,
    pub actor_email: Option<String>,
    pub action: String,
    pub target_type: Option<String>,
    pub target_id: Option<Uuid>,
    pub metadata: serde_json::Value,
    pub request_id: Option<String>,
    pub ip_address: Option<String>,
    pub created_at: DateTime<Utc>,
    /// The name of the connection the entry is about, or of the agent of its run. Absent
    /// when it no longer exists, or when the entry already carries a name.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
    /// The agent of the run the entry belongs to.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// The run the entry belongs to, while it exists.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogEntry {
    pub actor_type: String,
    pub actor_id: Option<Uuid>,
    pub actor_email: Option<String>,
    pub action: String,
    pub target_type: Option<String>,
    pub target_id: Option<Uuid>,
    pub metadata: serde_json::Value,
    pub request_id: Option<String>,
    pub ip_address: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: Uuid,
    pub org_id: Uuid,
    pub execution_id: Uuid,
    pub status: String,
    pub requested_action: serde_json::Value,
    pub decided_by: Option<Uuid>,
    /// The decider's email (joined from `users`); `null` while pending or if the user
    /// was removed.
    #[sqlx(default)]
    #[serde(default)]
    pub decided_by_email: Option<String>,
    pub decided_at: Option<DateTime<Utc>>,
    /// For a Git change approval this is the confirmation `reviewed <object ID>`.
    pub comment: Option<String>,
    /// The reviewer's own words on a Git change approval (#659).
    #[sqlx(default)]
    #[serde(default)]
    pub review_note: Option<String>,
    /// Set when the approved action failed: `not_applied` when nothing changed, `unknown`
    /// when it got no usable answer and may have been applied.
    #[sqlx(default)]
    #[serde(default)]
    pub call_outcome: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalWithExecution {
    #[sqlx(flatten)]
    #[serde(flatten)]
    #[schema(inline)]
    pub approval: Approval,
    pub agent_name: String,
    pub agent_id: Uuid,
    pub execution_status: String,
    /// What the run was asked to do, so requests of one agent can be told apart.
    #[sqlx(default)]
    pub task: Option<String>,
    /// The agent version the run uses.
    #[sqlx(default)]
    pub agent_version: Option<i32>,
    /// How the run started: `manual`, `schedule`, `api` and so on.
    #[sqlx(default)]
    pub trigger_source: Option<String>,
    /// Who started the run, when a person or their API token did.
    #[sqlx(default)]
    pub requested_by_email: Option<String>,
    /// The same person's ID, for the check of who may decide. Not part of any answer.
    #[sqlx(default)]
    #[serde(skip)]
    pub requested_by: Option<Uuid>,
    /// The agent team run the run is a step of.
    #[sqlx(default)]
    pub team_run_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSummary {
    pub total_agents: i64,
    pub active_agents: i64,
    pub paused_agents: i64,
    pub draft_agents: i64,
    pub executions_24h: i64,
    pub failed_executions_24h: i64,
    /// Runs a worker is busy with. Runs that wait in the queue or for a person are not in it.
    pub running_executions: i64,
    /// Runs no worker has taken yet.
    #[serde(default)]
    pub queued_executions: i64,
    /// Runs paused until a person decides an action.
    #[serde(default)]
    pub waiting_executions: i64,
    pub total_connections: i64,
    pub enabled_triggers: i64,
    pub recent_executions: Vec<ExecutionRecord>,
    /// A run on a harness that does real work has succeeded, at any time.
    #[serde(default)]
    pub real_run_done: bool,
    /// A run on the simulating mock harness has succeeded, at any time.
    #[serde(default)]
    pub simulated_run_done: bool,
    pub pending_approvals: i64,
    /// Pending change proposals on agents and skills the caller can see (#86).
    #[serde(default)]
    pub pending_changes: i64,
}

/// The numbers every page shows, without the rest of the dashboard.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardCounters {
    pub running_executions: i64,
    pub queued_executions: i64,
    pub waiting_executions: i64,
    pub pending_approvals: i64,
    pub pending_changes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    pub id: Uuid,
    pub org_id: Uuid,
    #[sqlx(default)]
    pub owner_user_id: Option<Uuid>,
    #[sqlx(default)]
    pub owner_team_id: Option<Uuid>,
    #[sqlx(default)]
    pub visibility: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub content: String,
    pub files: serde_json::Value,
    /// Command-line tools the skill needs on the worker (ADR 0018). Versioned with it.
    #[sqlx(default)]
    #[serde(default)]
    pub required_tools: Vec<String>,
    pub version: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct WorkerTokenRecord {
    pub id: Uuid,
    pub org_id: Uuid,
    pub profile_id: Option<Uuid>,
    pub name: String,
    pub token_prefix: String,
    pub token_hash: String,
    pub harnesses: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    /// See [`Self::is_draining`].
    #[serde(default)]
    pub draining_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentTeam {
    pub id: Uuid,
    pub org_id: Uuid,
    #[sqlx(default)]
    pub owner_user_id: Option<Uuid>,
    #[sqlx(default)]
    pub owner_team_id: Option<Uuid>,
    #[sqlx(default)]
    pub visibility: String,
    pub name: String,
    pub description: String,
    pub definition: serde_json::Value,
    #[sqlx(default)]
    pub a2a_enabled: bool,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_poll_at: Option<DateTime<Utc>>,
    pub last_poll_error: Option<String>,
    /// Page of the work source listing the next poll starts at (#660).
    #[sqlx(default)]
    #[serde(skip)]
    pub work_source_page: i32,
    /// The provider asked to wait: the work source is not polled before this time.
    #[sqlx(default)]
    #[serde(skip)]
    pub work_source_not_before: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamRun {
    pub id: Uuid,
    pub org_id: Uuid,
    pub team_id: Uuid,
    pub status: String,
    pub input: serde_json::Value,
    pub output: Option<serde_json::Value>,
    pub error: Option<String>,
    pub requested_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub archived_at: Option<DateTime<Utc>>,
    #[sqlx(default)]
    pub advance_claimed_at: Option<DateTime<Utc>>,
    /// Client-supplied key that made starting this run safe to retry.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// Delivery result under the source's completion policy (#658). Absent for runs
    /// without one. `status` above is how the run itself ended.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<orbit_contracts::delivery::DeliveryResult>)]
    pub delivery: Option<serde_json::Value>,
    /// A step of the run waits for a person to decide an action. The run stays `running`
    /// meanwhile.
    #[sqlx(default)]
    #[serde(default)]
    pub waiting_for_approval: bool,
}

/// One incoming workflow edge that activated a team step. `step` is `null` for an
/// entry edge, which has no source step.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamStepActivation {
    pub edge: String,
    #[serde(default)]
    pub step: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamStep {
    pub id: Uuid,
    pub run_id: Uuid,
    pub org_id: Uuid,
    pub step_index: i32,
    pub name: String,
    pub agent_id: Uuid,
    pub agent_version_id: Uuid,
    pub skills: Vec<String>,
    pub status: String,
    pub execution_id: Option<Uuid>,
    pub input: serde_json::Value,
    pub output: Option<serde_json::Value>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Workflow runs: the id of the workflow step this ran. `null` for pipeline and
    /// native runs.
    pub node_id: Option<String>,
    /// Workflow runs: 1 for the first time the workflow step ran, 2 for the second…
    pub attempt: i32,
    /// Workflow runs: the outcome label that routed the workflow, if the step has
    /// outcomes. Written when the step is settled.
    pub outcome: Option<String>,
    /// How `outcome` was obtained: `tool` (the step called `report_outcome`), `text`
    /// (the `OUTCOME:` line of its answer) or `operator` (a person chose it for a step
    /// that needed attention). `null` without an outcome and for steps settled before
    /// this was recorded.
    pub reported_via: Option<String>,
    /// The label the step reported through the broker while it ran, if it did. It
    /// stays when the step's execution failed afterwards; `outcome` is then `null`.
    pub reported_outcome: Option<String>,
    pub reported_at: Option<DateTime<Utc>>,
    /// The step's execution waits for a person to decide an action. Filled when steps are
    /// listed.
    #[sqlx(default)]
    #[serde(default)]
    pub waiting_for_approval: bool,
    /// When a worker started the step's execution. Filled when steps are listed; a
    /// pipeline step has no `startedAt` of its own.
    #[sqlx(default)]
    #[serde(default)]
    pub execution_started_at: Option<DateTime<Utc>>,
    /// The status of the step's execution when the steps were listed. Not in the API answer.
    #[sqlx(default)]
    #[serde(skip)]
    pub execution_status: Option<String>,
    /// The object the step reported with that label, for a step that declares an
    /// `outputSchema`. Its shape was checked when it was stored; what it says is the
    /// agent's statement.
    #[schema(value_type = Option<Object>)]
    pub reported_data: Option<serde_json::Value>,
    /// Workflow runs: the lines that started this step, as
    /// `[{ "edge": lineId, "step": sourceStepIndex | null }]`.
    #[schema(value_type = Vec<TeamStepActivation>)]
    pub activated_by: serde_json::Value,
    /// The step's agent name now (`name` is the workflow step name in workflow runs).
    /// Filled when steps are listed; `null` if the agent was deleted.
    #[sqlx(default)]
    #[serde(default)]
    pub agent_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerLaunch {
    pub id: Uuid,
    pub org_id: Uuid,
    pub profile_id: Uuid,
    pub name: String,
    pub target: String,
    pub status: String,
    pub runtime_id: Option<String>,
    pub image: String,
    /// Worker replicas this launch asks for; 1 for single-execution Jobs and Docker.
    #[sqlx(default)]
    pub replicas: i32,
    pub worker_id: Option<String>,
    pub worker_token_id: Option<Uuid>,
    pub error: Option<String>,
    #[sqlx(default)]
    pub relaunch_required: bool,
    /// Whether the launch exists for exactly one execution. It ends with that run, so it is
    /// not one to start again.
    #[sqlx(default)]
    #[serde(
        rename = "singleExecution",
        serialize_with = "serialize_is_set",
        skip_deserializing
    )]
    #[schema(value_type = bool)]
    pub single_execution_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub stopped_at: Option<DateTime<Utc>>,
    pub archived_at: Option<DateTime<Utc>>,
}

fn serialize_is_set<S: serde::Serializer>(
    value: &Option<Uuid>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_bool(value.is_some())
}

/// What a response says about a stored profile variable: never the value.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnvVarState {
    pub has_value: bool,
}

/// Keys an inline env mapping may carry. `value` is stored but never serialized back;
/// `hasValue` is a response-only marker that lets an edit preserve a stored value.
pub const INLINE_ENV_MAPPING_KEYS: [&str; 6] = [
    "envVar",
    "connectionId",
    "secretKey",
    "secretRef",
    "value",
    "hasValue",
];

fn serialize_env_redacted<S: serde::Serializer>(
    env: &serde_json::Value,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let empty = serde_json::Map::new();
    let map = env.as_object().unwrap_or(&empty);
    let mut out = serializer.serialize_map(Some(map.len()))?;
    for (name, value) in map {
        let has_value = value.as_str().is_some_and(|text| !text.is_empty());
        out.serialize_entry(name, &EnvVarState { has_value })?;
    }
    out.end()
}

/// What a response carries for `env` is names and flags, never values, so there is
/// nothing to read back: a deserialized profile has no env. (Not `skip_deserializing`:
/// that also drops the field from the OpenAPI schema, and the response does contain it.)
fn deserialize_env_ignored<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<serde_json::Value, D::Error> {
    use serde::Deserialize;
    serde::de::IgnoredAny::deserialize(deserializer)?;
    Ok(serde_json::Value::Null)
}

fn serialize_env_mappings_refs<S: serde::Serializer>(
    mappings: &serde_json::Value,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::Serialize;
    let cleaned = match mappings {
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|item| match item {
                    serde_json::Value::Object(map) => {
                        let has_value = map
                            .get("value")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|value| !value.is_empty());
                        let mut clean: serde_json::Map<String, serde_json::Value> = map
                            .iter()
                            .filter(|(key, _)| {
                                matches!(
                                    key.as_str(),
                                    "envVar" | "connectionId" | "secretKey" | "secretRef"
                                )
                            })
                            .map(|(key, value)| (key.clone(), value.clone()))
                            .collect();
                        if has_value {
                            clean.insert("hasValue".into(), serde_json::Value::Bool(true));
                        }
                        serde_json::Value::Object(clean)
                    }
                    other => other.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    };
    cleaned.serialize(serializer)
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerProfile {
    pub id: Uuid,
    pub org_id: Uuid,
    #[sqlx(default)]
    pub owner_user_id: Option<Uuid>,
    #[sqlx(default)]
    pub owner_team_id: Option<Uuid>,
    #[sqlx(default)]
    pub visibility: String,
    pub name: String,
    pub harness_kind: String,
    pub target: String,
    pub execution_driver: String,
    pub image: String,
    pub image_tag: String,
    /// Fixed number of worker pods for a long-lived Kubernetes setup (1..=20).
    #[sqlx(default)]
    pub replicas: i32,
    #[sqlx(default)]
    pub agent_scope: String,
    pub agent_ids: Vec<Uuid>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub auth_secret_name: Option<String>,
    /// Stored variable values are never returned: a response has the names and a `hasValue`
    /// flag.
    // AGENTS.md rule 4. Read the field directly for the launcher payload and for update
    // merging.
    #[serde(
        serialize_with = "serialize_env_redacted",
        deserialize_with = "deserialize_env_ignored",
        default
    )]
    #[schema(value_type = std::collections::BTreeMap<String, EnvVarState>)]
    pub env: serde_json::Value,
    /// References only (`envVar` plus `connectionId` / `secretKey` / `secretRef`); any
    /// other key stored by an older version is dropped from responses.
    #[sqlx(default)]
    #[serde(
        serialize_with = "serialize_env_mappings_refs",
        default,
        skip_deserializing
    )]
    pub env_mappings: serde_json::Value,
    pub resources: serde_json::Value,
    #[sqlx(default)]
    pub allow_web_search: bool,
    #[sqlx(default)]
    pub allow_web_fetch: bool,
    #[sqlx(default)]
    pub allow_glab: bool,
    #[sqlx(default)]
    pub allow_gh: bool,
    #[sqlx(default)]
    pub native_tool_permissions: serde_json::Value,
    /// Catalog tool slugs the launcher delivers to this profile's workers (ADR 0018).
    #[sqlx(default)]
    #[serde(default)]
    pub tools: Vec<String>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The variable sets its workers get. Only set by the list.
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_mapping_ids: Option<Vec<Uuid>>,
}

/// Stored tool policy rule. `matcher` is JSON so the domain type is the single source of
/// truth for matching fields; a row whose action or matcher cannot be read becomes a
/// `deny` rule when execution context is built, never a dropped one.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolPolicy {
    pub id: Uuid,
    pub org_id: Uuid,
    #[sqlx(default)]
    pub owner_user_id: Option<Uuid>,
    #[sqlx(default)]
    pub owner_team_id: Option<Uuid>,
    #[sqlx(default)]
    pub visibility: String,
    pub agent_id: Option<Uuid>,
    pub name: String,
    pub priority: i32,
    pub enabled: bool,
    pub action: String,
    pub matcher: serde_json::Value,
    pub reason: Option<String>,
    pub impact: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CustomRole {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    pub permissions: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnvMapping {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    pub description: String,
    #[serde(serialize_with = "serialize_env_mappings_refs")]
    pub mappings: serde_json::Value,
    pub owner_user_id: Option<Uuid>,
    pub owner_team_id: Option<Uuid>,
    pub visibility: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    pub kind: String,
    pub agent_id: Option<Uuid>,
    /// All agent targets. Empty with an empty team_id means organisation-wide.
    #[sqlx(default)]
    pub agent_ids: Vec<Uuid>,
    pub team_id: Option<Uuid>,
    pub events: Vec<String>,
    pub secret_ref: String,
    pub template: Option<String>,
    pub telegram_chat_id: Option<String>,
    pub telegram_message_thread_id: Option<String>,
    /// S3 bucket/endpoint/prefix settings; empty for other output kinds.
    pub config: serde_json::Value,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct OutputDeliveryJob {
    pub id: Uuid,
    pub org_id: Uuid,
    pub output_id: Uuid,
    pub execution_id: Option<Uuid>,
    pub team_run_id: Option<Uuid>,
    /// Set when the delivery announces an approval that waits.
    pub approval_id: Option<Uuid>,
    pub attempts: i32,
    pub claim_token: Uuid,
    /// Multi-part messages (Telegram) already accepted by the destination on previous
    /// attempts. A retry resumes after this part.
    pub parts_sent: i32,
}

/// One delivery of an output, for showing its history. `task` and `agent_name` come from
/// the run it reports on (absent once that run is deleted).
#[derive(Debug, Clone, FromRow)]
pub struct OutputDelivery {
    pub id: Uuid,
    pub output_id: Uuid,
    pub execution_id: Option<Uuid>,
    pub team_run_id: Option<Uuid>,
    /// Set when it announced an approval; `execution_id` is then the run that asked.
    pub approval_id: Option<Uuid>,
    pub status: String,
    pub attempts: i32,
    pub response_status: Option<i32>,
    pub last_error: Option<String>,
    pub next_attempt_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub task: Option<String>,
    pub agent_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccessTeam {
    pub id: Uuid,
    pub org_id: Uuid,
    pub name: String,
    pub slug: String,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamMember {
    pub team_id: Uuid,
    pub user_id: Uuid,
    pub role: String,
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
mod redaction_tests {
    use super::*;

    fn profile(env: serde_json::Value, mappings: serde_json::Value) -> WorkerProfile {
        WorkerProfile {
            id: Uuid::nil(),
            org_id: Uuid::nil(),
            owner_user_id: None,
            owner_team_id: None,
            visibility: "org".into(),
            name: "p".into(),
            harness_kind: "mock".into(),
            target: "docker".into(),
            execution_driver: "process".into(),
            image: "i".into(),
            image_tag: "".into(),
            replicas: 1,
            agent_scope: "all".into(),
            agent_ids: vec![],
            provider: None,
            model: None,
            auth_secret_name: None,
            env,
            env_mappings: mappings,
            resources: serde_json::json!({}),
            allow_web_search: false,
            allow_web_fetch: false,
            allow_glab: false,
            allow_gh: false,
            native_tool_permissions: serde_json::json!({}),
            tools: vec![],
            enabled: true,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            env_mapping_ids: None,
        }
    }

    #[test]
    fn serialized_profiles_carry_names_and_flags_never_values() {
        let profile = profile(
            serde_json::json!({ "KEY": "sk-secret", "EMPTY": "" }),
            serde_json::json!([{ "envVar": "A", "secretKey": "k", "value": "sk-stray" }]),
        );
        let json = serde_json::to_value(&profile).unwrap();
        assert_eq!(
            json["env"],
            serde_json::json!({ "KEY": { "hasValue": true }, "EMPTY": { "hasValue": false } })
        );
        assert_eq!(
            json["envMappings"],
            serde_json::json!([{ "envVar": "A", "secretKey": "k", "hasValue": true }])
        );
        assert!(!json.to_string().contains("sk-"));
        // The raw field is untouched for the launcher payload.
        assert_eq!(profile.env["KEY"], "sk-secret");
    }
}

/// One record that refers to a connection, for the Connectors list's "Used by". The same
/// sources as the delete check: agents (current version, or an active execution), agent
/// teams, environment mappings, worker profiles and responsibilities that are not retired.
/// The access fields let the API hide what a caller cannot see.
#[derive(Debug, Clone, FromRow)]
pub struct ConnectionUsageRow {
    pub connection_id: Uuid,
    /// `agent`, `agent_team`, `environment`, `worker_profile` or `responsibility`.
    pub kind: String,
    pub id: Uuid,
    pub name: String,
    pub owner_user_id: Option<Uuid>,
    pub owner_team_id: Option<Uuid>,
    pub visibility: String,
    /// What an agent's current version asks for through the connection.
    pub capabilities: Vec<String>,
}
