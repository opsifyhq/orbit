//! Shared execution preflight (issue #140).
//!
//! Every path that starts an execution on behalf of an identity goes through the checks
//! in this module so they cannot drift apart: manual execute, rerun, runtime start and
//! ticks, scheduled triggers, team runs/steps and queue starts. The checks are:
//!
//! 1. the identity can **use** the agent and it is not archived,
//! 2. the identity can **use** every connection bound in the spec (plus any extra
//!    connection ids, e.g. a team's shared connections) and the platform-managed model
//!    provider,
//! 3. the harness is enabled and not `planned` (scaffolded adapters may run),
//! 4. the agent's `autonomy.maxExecutionsPerHour` quota has headroom.
//!
//! The quota (and, for manual runs, reruns and triggers, `maxConcurrentExecutions`) is
//! checked again under a per-agent lock when the execution is inserted, see
//! [`create_execution_within_agent_limits`]; the earlier checks only fail fast.
//!
//! Callers with an HTTP request build the [`AccessScope`] from the request identity.
//! Background callers have no request: trigger fires, runtime ticks and team steps all go
//! through [`evaluate_background`], which resolves a stored identity with
//! [`background_access`] (trigger owner, runtime creator, team-run requester), loads its
//! scope with `AccessScope::load_for_user` (access is re-evaluated at run time) and returns
//! a [`BackgroundVerdict`] the caller maps to its own action.
//!
//! Other entry points that need the same rules (for example the trigger-create and queue
//! visibility fixes in #135 / #132) can call [`Preflight::authorize_access`] or
//! [`authorize_team_run`] directly.

use uuid::Uuid;

use orbit_domain::{AgentSpec, HarnessKind, ValidationIssue};
use orbit_store::{Agent, StoreError};

use crate::access::AccessScope;
use crate::error::ApiError;
use crate::state::AppState;

/// Attach a field path to an access error so clients see which reference was refused.
fn with_field(mut error: ApiError, path: impl Into<String>) -> ApiError {
    error.details = vec![ValidationIssue::new(path, error.message.clone())];
    error
}

/// Require use rights on one connection. `404` when invisible, `403` when visible but
/// the role cannot use it.
pub async fn require_connection_use(
    state: &AppState,
    org_id: Uuid,
    access: &AccessScope,
    connection_id: Uuid,
    path: &str,
) -> Result<(), ApiError> {
    let connection = match state.store.get_connection(org_id, connection_id).await {
        Ok(connection) => connection,
        Err(StoreError::NotFound(_)) => {
            return Err(with_field(
                ApiError::not_found(format!(
                    "connection {connection_id} was not found or is no longer accessible; choose another connection"
                )),
                path,
            ));
        }
        Err(error) => return Err(with_field(error.into(), path)),
    };
    access
        .require_use(
            "connection",
            connection.owner_user_id,
            connection.owner_team_id,
            &connection.visibility,
        )
        .map_err(|error| with_field(error, path))
}

/// Issues for skill slugs the principal may not use. A skill the caller cannot see or use
/// is reported exactly like a missing one ("unknown skill"), so private slugs do not leak.
/// `path` is the field name; with `indexed` each issue is reported at `path[idx]`.
pub async fn unusable_skill_issues(
    state: &AppState,
    org_id: Uuid,
    access: &AccessScope,
    slugs: &[String],
    path: &str,
    indexed: bool,
) -> Result<Vec<ValidationIssue>, ApiError> {
    let mut issues = Vec::new();
    for (idx, slug) in slugs.iter().enumerate() {
        let usable = match state.store.get_skill_by_slug(org_id, slug).await? {
            Some(skill) => {
                access.can_use(skill.owner_user_id, skill.owner_team_id, &skill.visibility)
            }
            None => false,
        };
        if !usable {
            let field = if indexed {
                format!("{path}[{idx}]")
            } else {
                path.to_string()
            };
            issues.push(ValidationIssue::new(
                field,
                format!("unknown skill '{slug}'"),
            ));
        }
    }
    Ok(issues)
}

/// Require that the principal may use every skill slug (agent specs, executions, teams).
/// Failures are a 422 with an "unknown skill" field error, identical to a missing skill.
pub async fn require_skills_use(
    state: &AppState,
    org_id: Uuid,
    access: &AccessScope,
    slugs: &[String],
    path: &str,
    indexed: bool,
) -> Result<(), ApiError> {
    let issues = unusable_skill_issues(state, org_id, access, slugs, path, indexed).await?;
    if issues.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(issues))
    }
}

/// Check only unsupported limits so other legacy fields retain their existing semantics.
pub(crate) fn require_supported_limits(spec: &AgentSpec) -> Result<(), ApiError> {
    if let Some(issue) = spec
        .resources
        .unsupported_output_cap()
        .or_else(|| spec.resources.unsupported_network())
    {
        return Err(ApiError::validation(vec![issue]));
    }
    Ok(())
}

/// Used by agent create/update/import (the author must be able to use what they bind)
/// and by the execution preflight (the runner must be able to use what the agent binds).
/// Skills are checked at authoring time via [`require_spec_use`]: running a shared agent
/// does not require the runner to have been granted the agent's own skills.
pub async fn require_spec_references_use(
    state: &AppState,
    org_id: Uuid,
    access: &AccessScope,
    spec: &AgentSpec,
) -> Result<(), ApiError> {
    require_supported_limits(spec)?;
    for (idx, binding) in spec.connectors.iter().enumerate() {
        if let Some(connection_id) = binding.connection_id {
            require_connection_use(
                state,
                org_id,
                access,
                connection_id,
                &format!("spec.connectors[{idx}].connectionId"),
            )
            .await?;
        }
    }
    // Both management modes: a harness-managed model that names a provider still gets
    // that provider's credential injected by the worker context (issue #193).
    if let Some(name) = &spec.model.provider {
        require_provider_use(state, org_id, access, name, "spec.model.provider").await?;
    }
    Ok(())
}

/// Authoring-time check: connections, provider and skills of a spec the caller is saving.
pub async fn require_spec_use(
    state: &AppState,
    org_id: Uuid,
    access: &AccessScope,
    spec: &AgentSpec,
) -> Result<(), ApiError> {
    require_skills_use(state, org_id, access, &spec.skills, "spec.skills", true).await?;
    require_spec_references_use(state, org_id, access, spec).await
}

/// Require use rights on a provider named in a model binding. Names that match no
/// provider row are harness-local (nothing platform-owned to protect) and pass; the
/// platform-managed path rejects unknown names separately.
pub async fn require_provider_use(
    state: &AppState,
    org_id: Uuid,
    access: &AccessScope,
    name: &str,
    path: &str,
) -> Result<(), ApiError> {
    if let Some(provider) = state.store.get_provider_by_name(org_id, name).await? {
        access
            .require_use(
                "provider",
                provider.owner_user_id,
                provider.owner_team_id,
                &provider.visibility,
            )
            .map_err(|error| with_field(error, path))?;
    }
    Ok(())
}

/// Parse a harness name from a request, or a validation issue at `path` naming the
/// known harnesses. The one place request handlers turn a harness string into a kind.
pub fn parse_harness_issue(path: &str, value: &str) -> Result<HarnessKind, ValidationIssue> {
    value.parse::<HarnessKind>().map_err(|_| {
        let known: Vec<&str> = HarnessKind::ALL.iter().map(|kind| kind.as_str()).collect();
        ValidationIssue::new(
            path,
            format!("unknown harness '{value}'; use {}", known.join(", ")),
        )
    })
}

/// [`parse_harness_issue`] as a validation error.
pub fn parse_harness(path: &str, value: &str) -> Result<HarnessKind, ApiError> {
    parse_harness_issue(path, value).map_err(|issue| ApiError::validation(vec![issue]))
}

/// Reject a disabled or planned harness. Scaffolded adapters are allowed so they can be
/// exercised against the real CLI before being marked available.
pub async fn require_harness_available(
    state: &AppState,
    org_id: Uuid,
    harness: HarnessKind,
) -> Result<(), ApiError> {
    require_harness_available_at(state, org_id, harness, "harness").await
}

/// [`require_harness_available`] reporting the issue at `path` (for a request field not
/// called `harness`, such as `defaultHarness`).
pub async fn require_harness_available_at(
    state: &AppState,
    org_id: Uuid,
    harness: HarnessKind,
    path: &str,
) -> Result<(), ApiError> {
    if let Some(record) = state
        .store
        .get_harness_by_kind(org_id, harness.as_str())
        .await?
    {
        let planned = record.implementation_status == "planned";
        if !record.enabled || planned {
            let reason = if record.enabled {
                record.implementation_status.clone()
            } else {
                "disabled".to_string()
            };
            return Err(ApiError::validation(vec![ValidationIssue::new(
                path,
                format!("harness '{harness}' is {reason} and cannot run executions"),
            )]));
        }
    }
    Ok(())
}

/// The issue for a spec that asks ORBIT to supply the model (`model.management:
/// platform`) on a harness whose descriptor says it cannot take a platform provider.
/// Such a harness (Claude Code) would otherwise run its own default model instead of the
/// configured one, without saying so. Agent saves and runs both refuse it.
pub(crate) fn unsupported_model_issue(
    registry: &orbit_harness::HarnessRegistry,
    harness: HarnessKind,
    spec: &AgentSpec,
) -> Option<ValidationIssue> {
    if spec.model.management != orbit_domain::ModelManagement::Platform {
        return None;
    }
    let supported = registry.get(harness).is_none_or(|adapter| {
        adapter
            .descriptor()
            .capabilities
            .supports_platform_providers
    });
    (!supported).then(|| {
        ValidationIssue::new(
            "spec.model.management",
            format!(
                "harness '{harness}' cannot use a platform provider; set model management to \
                 harness or run the agent on a harness that supports platform providers"
            ),
        )
    })
}

/// Refuse a run that [`unsupported_model_issue`] objects to.
pub(crate) fn require_supported_model(
    registry: &orbit_harness::HarnessRegistry,
    harness: HarnessKind,
    spec: &AgentSpec,
) -> Result<(), ApiError> {
    match unsupported_model_issue(registry, harness, spec) {
        Some(issue) => Err(ApiError::validation(vec![issue])),
        None => Ok(()),
    }
}

/// Enforce `autonomy.maxExecutionsPerHour` for the agent (`429` when reached).
pub async fn require_hourly_quota(
    state: &AppState,
    org_id: Uuid,
    agent_id: Uuid,
    spec: &AgentSpec,
) -> Result<(), ApiError> {
    if let Some(max_per_hour) = spec.autonomy.max_executions_per_hour {
        let since = chrono::Utc::now() - chrono::Duration::hours(1);
        let count = state
            .store
            .count_executions_since(org_id, agent_id, since)
            .await?;
        if count >= max_per_hour as i64 {
            return Err(ApiError::rate_limited(format!(
                "agent execution quota reached ({max_per_hour}/hour)"
            )));
        }
    }
    Ok(())
}

/// Which per-agent limits [`create_execution_within_agent_limits`] enforces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentLimits {
    /// `resources.maxConcurrentExecutions` and `autonomy.maxExecutionsPerHour`: manual
    /// runs, reruns and scheduled triggers.
    ConcurrencyAndQuota,
    /// Only the hourly quota: team steps and runtime ticks, which have never counted
    /// against the agent's concurrency limit.
    QuotaOnly,
}

/// Create an execution while holding the agent's execution lock, so the active count and
/// the hourly quota are checked against what is stored when the row is inserted (#433).
/// Without the lock, parallel requests all read the same count and all insert.
///
/// A request whose idempotency key already names an execution of this agent returns that
/// execution without counting against the limits; a key used for another agent is a
/// `409`. Breaching a limit, or waiting too long for the lock, is a `429`
/// (`rate_limited`). The lock is the licence-limit advisory lock under a per-agent key,
/// taken before (and released after) the installation-wide execution licence lock.
pub async fn create_execution_within_agent_limits(
    state: &AppState,
    new: orbit_store::executions::NewExecution<'_>,
    spec: &AgentSpec,
    limits: AgentLimits,
) -> Result<orbit_store::ExecutionRecord, ApiError> {
    if let Some(existing) = replay(state, &new).await? {
        return Ok(existing);
    }
    let _agent_lock = state
        .store
        .license_limit_guard(&format!("agent-executions:{}", new.agent_id))
        .await
        .map_err(|error| match error {
            orbit_store::StoreError::Conflict(_) => ApiError::rate_limited(
                "the agent is busy starting another execution; retry shortly",
            ),
            other => other.into(),
        })?;
    // A concurrent request with the same key may have created it while this one waited.
    if let Some(existing) = replay(state, &new).await? {
        return Ok(existing);
    }
    if limits == AgentLimits::ConcurrencyAndQuota {
        let load = state
            .store
            .agent_load(
                new.org_id,
                new.agent_id,
                crate::handlers::catalog::LIVE_WORKER_SECS,
            )
            .await?;
        load.may_start(spec.resources.max_concurrent_executions)
            .map_err(start_refused)?;
    }
    require_hourly_quota(state, new.org_id, new.agent_id, spec).await?;
    state.create_execution_with_limit(new).await
}

fn start_refused(refusal: orbit_domain::StartRefusal) -> ApiError {
    use orbit_domain::StartRefusal;
    ApiError::rate_limited(match refusal {
        StartRefusal::AtLimit { active, maximum } => format!(
            "agent already has {active} active execution(s); maxConcurrentExecutions is {maximum}"
        ),
        StartRefusal::TooManyWithoutWorker { waiting } => format!(
            "{waiting} executions of this agent are already waiting and no online worker can take \
             them. Start a worker for them or cancel some, then try again."
        ),
    })
}

async fn replay(
    state: &AppState,
    new: &orbit_store::executions::NewExecution<'_>,
) -> Result<Option<orbit_store::ExecutionRecord>, ApiError> {
    let Some(key) = new.idempotency_key else {
        return Ok(None);
    };
    match state
        .store
        .get_execution_by_idempotency_key(new.org_id, key)
        .await?
    {
        Some(existing) if existing.agent_id != new.agent_id => Err(ApiError::conflict(
            "this idempotency key was already used for another execution",
        )),
        other => Ok(other),
    }
}

/// The single execution preflight. Build it with the agent, the spec that will actually
/// run (after any overrides) and the harness that will run it.
pub struct Preflight<'a> {
    pub state: &'a AppState,
    pub org_id: Uuid,
    pub access: &'a AccessScope,
    pub agent: &'a Agent,
    pub spec: &'a AgentSpec,
    pub harness: HarnessKind,
    /// Connections used outside the agent spec (team shared connections, work source).
    pub extra_connection_ids: &'a [Uuid],
}

impl Preflight<'_> {
    /// Agent state + use, spec connections/provider use, extra connections use.
    pub async fn authorize_access(&self) -> Result<(), ApiError> {
        // Access first: an agent the identity cannot see answers 404 whatever its state.
        self.access.require_use(
            "agent",
            self.agent.owner_user_id,
            self.agent.owner_team_id,
            &self.agent.visibility,
        )?;
        if self.agent.status == "archived" {
            return Err(ApiError::bad_request("archived agents cannot be executed"));
        }
        require_spec_references_use(self.state, self.org_id, self.access, self.spec).await?;
        for (idx, connection_id) in self.extra_connection_ids.iter().enumerate() {
            require_connection_use(
                self.state,
                self.org_id,
                self.access,
                *connection_id,
                &format!("connectionIds[{idx}]"),
            )
            .await?;
        }
        Ok(())
    }

    pub async fn check_harness(&self) -> Result<(), ApiError> {
        require_supported_model(&self.state.registry, self.harness, self.spec)?;
        require_harness_available(self.state, self.org_id, self.harness).await
    }

    pub async fn check_quota(&self) -> Result<(), ApiError> {
        require_hourly_quota(self.state, self.org_id, self.agent.id, self.spec).await
    }

    /// Access, harness and quota, in that order.
    pub async fn run(&self) -> Result<(), ApiError> {
        self.authorize_access().await?;
        self.check_harness().await?;
        self.check_quota().await
    }
}

/// Team-level preflight before a run is created: the identity must be able to use the
/// team, every step agent (with its connections/provider) and the team's connections.
/// Harness and quota are evaluated per step by [`Preflight::run`] when the step starts.
pub async fn authorize_team_run(
    state: &AppState,
    org_id: Uuid,
    access: &AccessScope,
    team: &orbit_store::AgentTeam,
    step_agent_ids: &[Uuid],
    connection_ids: &[Uuid],
) -> Result<(), ApiError> {
    access.require_use(
        "agent team",
        team.owner_user_id,
        team.owner_team_id,
        &team.visibility,
    )?;
    let team_skills: Vec<String> = team
        .definition
        .get("skills")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    require_skills_use(state, org_id, access, &team_skills, "skills", false).await?;
    for (idx, connection_id) in connection_ids.iter().enumerate() {
        require_connection_use(
            state,
            org_id,
            access,
            *connection_id,
            &format!("connectionIds[{idx}]"),
        )
        .await?;
    }
    for agent_id in step_agent_ids {
        let agent = state.store.get_agent(org_id, *agent_id).await?;
        access.require_use(
            "agent",
            agent.owner_user_id,
            agent.owner_team_id,
            &agent.visibility,
        )?;
        let version = state.store.get_current_version(org_id, &agent).await?;
        let spec = crate::handlers::parse_spec(&version)?;
        require_spec_references_use(state, org_id, access, &spec).await?;
    }
    Ok(())
}

/// Identity for runs that have no HTTP caller: the first listed owner that exists.
/// `None` means a legacy, unowned resource; those keep running under platform authority
/// (only the non-identity checks apply). Pass the most specific owner first.
pub async fn background_access(
    state: &AppState,
    org_id: Uuid,
    owners: &[Option<Uuid>],
) -> Result<Option<AccessScope>, ApiError> {
    match owners.iter().flatten().next() {
        Some(user_id) => Ok(Some(
            AccessScope::load_for_user(state, org_id, *user_id).await?,
        )),
        None => Ok(None),
    }
}

/// Why a background start should wait instead of being refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelayReason {
    /// The harness is disabled or not yet available.
    HarnessUnavailable,
    /// The agent's `autonomy.maxExecutionsPerHour` quota is used up.
    HourlyQuota,
}

impl DelayReason {
    /// The reason a skipped schedule reports.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::HarnessUnavailable => "harness_unavailable",
            Self::HourlyQuota => "hourly_quota",
        }
    }
}

/// The outcome of [`evaluate_background`]. Callers decide what each verdict means for
/// them (fail and audit, halt, skip the tick, retry later).
#[derive(Debug)]
pub enum BackgroundVerdict {
    Allowed,
    /// The identity could not be loaded or may not run this (access, connections,
    /// provider, team use). The error is what the caller reports.
    Denied(ApiError),
    /// The run is allowed but cannot start now.
    Delayed(DelayReason, ApiError),
}

/// Inputs for [`evaluate_background`].
pub struct BackgroundPreflight<'a> {
    pub state: &'a AppState,
    pub org_id: Uuid,
    /// Candidate identities, most specific first (see [`background_access`]).
    pub owners: &'a [Option<Uuid>],
    pub agent: &'a Agent,
    pub spec: &'a AgentSpec,
    pub harness: HarnessKind,
    /// Connections used outside the agent spec (team shared connections, work source).
    pub extra_connection_ids: &'a [Uuid],
    /// For team steps: the identity must also be able to use the team.
    pub team: Option<&'a orbit_store::AgentTeam>,
}

/// The single preflight for starts without an HTTP caller (trigger fire, runtime tick,
/// team step): load the stored identity, check team use and [`Preflight::authorize_access`]
/// for it, then harness availability and the hourly quota. Unowned (legacy) resources skip
/// the identity checks and run under platform authority.
///
/// `Err` is a temporary storage failure: nothing was decided, so the caller tries again
/// instead of refusing the run.
pub async fn evaluate_background(
    input: &BackgroundPreflight<'_>,
) -> Result<BackgroundVerdict, ApiError> {
    match background_verdict(input).await {
        BackgroundVerdict::Denied(error) | BackgroundVerdict::Delayed(_, error)
            if error.is_transient() =>
        {
            Err(error)
        }
        verdict => Ok(verdict),
    }
}

async fn background_verdict(input: &BackgroundPreflight<'_>) -> BackgroundVerdict {
    // Even legacy unowned schedules without an access scope must respect limits.
    if let Err(error) = require_supported_limits(input.spec) {
        return BackgroundVerdict::Denied(error);
    }
    if let Err(error) = require_supported_model(&input.state.registry, input.harness, input.spec) {
        return BackgroundVerdict::Denied(error);
    }
    let access = match background_access(input.state, input.org_id, input.owners).await {
        Ok(access) => access,
        Err(error) => return BackgroundVerdict::Denied(error),
    };
    if let Some(access) = &access {
        if let Some(team) = input.team {
            if let Err(error) = access.require_use(
                "agent team",
                team.owner_user_id,
                team.owner_team_id,
                &team.visibility,
            ) {
                return BackgroundVerdict::Denied(error);
            }
        }
        let preflight = Preflight {
            state: input.state,
            org_id: input.org_id,
            access,
            agent: input.agent,
            spec: input.spec,
            harness: input.harness,
            extra_connection_ids: input.extra_connection_ids,
        };
        if let Err(error) = preflight.authorize_access().await {
            return BackgroundVerdict::Denied(error);
        }
    }
    if let Err(error) = require_harness_available(input.state, input.org_id, input.harness).await {
        return BackgroundVerdict::Delayed(DelayReason::HarnessUnavailable, error);
    }
    if let Err(error) =
        require_hourly_quota(input.state, input.org_id, input.agent.id, input.spec).await
    {
        return BackgroundVerdict::Delayed(DelayReason::HourlyQuota, error);
    }
    BackgroundVerdict::Allowed
}

/// The identity a background start acts as when it needs a full [`AuthContext`] (queue
/// auto-run, team-step auto-launch): the first of `owners` that is set, loaded from the
/// store so the user's current role and status apply. `None` when no owner is set.
///
/// Background paths never act as a made-up user: the nil UUID is not a user, and every
/// `requested_by` / `created_by` column is a foreign key to `users` (#383).
pub async fn background_identity(
    state: &AppState,
    org_id: Uuid,
    owners: &[Option<Uuid>],
) -> Result<Option<orbit_security::AuthContext>, ApiError> {
    let Some(user_id) = owners.iter().flatten().next().copied() else {
        return Ok(None);
    };
    let user = state.store.get_user(org_id, user_id).await?;
    if user.status != "active" {
        return Err(ApiError::forbidden("the run's identity is disabled"));
    }
    let role = user
        .role
        .parse::<orbit_domain::UserRole>()
        .unwrap_or(orbit_domain::UserRole::Viewer);
    Ok(Some(orbit_security::AuthContext {
        user_id,
        org_id,
        email: user.email,
        display_name: user.display_name,
        role,
        method: orbit_security::AuthMethod::ApiToken,
        scopes: Vec::new(),
        token_id: None,
    }))
}

/// Record a refused background run (trigger fire, runtime tick) in the audit log with a
/// system actor so operators can see why it did not start.
pub async fn audit_denied_run(
    state: &AppState,
    org_id: Uuid,
    action: &str,
    target_type: &str,
    target_id: Uuid,
    error: &ApiError,
    identity: Option<Uuid>,
) {
    let result = state
        .store
        .append_audit_log(
            org_id,
            "system",
            identity,
            None,
            action,
            Some(target_type),
            Some(target_id),
            serde_json::json!({ "error": error.message, "code": error.code }),
            None,
            None,
        )
        .await;
    if let Err(err) = result {
        tracing::error!(error = %err, action, "failed to write audit log");
    }
}

/// Fail a team run whose next step cannot start because the requester lost access (or
/// the step is otherwise refused with a client error). Without this the 2 second team
/// poller would retry the same refused step forever.
pub async fn fail_team_run(
    state: &AppState,
    run: &orbit_store::TeamRun,
    error: &ApiError,
) -> anyhow::Result<()> {
    let message = format!("next step could not start: {}", error.message);
    // Its outcome is applied by `team_runs::reconcile_team_outcomes`.
    state
        .store
        .finish_team_run(run.id, "failed", None, Some(&message))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_models_need_a_harness_that_takes_them() {
        let registry = orbit_harness::HarnessRegistry::builtin();
        let mut spec: AgentSpec = serde_json::from_value(serde_json::json!({
            "model": { "management": "platform", "provider": "p", "model": "m" },
            "instructions": { "system": "s" }
        }))
        .unwrap();
        let error = require_supported_model(&registry, HarnessKind::ClaudeCode, &spec)
            .expect_err("Claude Code cannot take a platform provider");
        assert_eq!(error.details[0].path, "spec.model.management");
        for harness in [HarnessKind::OpenCode, HarnessKind::Pi, HarnessKind::Mock] {
            assert!(require_supported_model(&registry, harness, &spec).is_ok());
        }
        spec.model.management = orbit_domain::ModelManagement::Harness;
        assert!(require_supported_model(&registry, HarnessKind::ClaudeCode, &spec).is_ok());
    }
}
