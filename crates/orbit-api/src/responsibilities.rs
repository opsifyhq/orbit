//! What a responsibility's owner may still do (#738, ADR 0025).
//!
//! A responsibility is created with its owner's permissions, and those can change
//! afterwards: the owner is disabled, loses a team, an agent is archived, a
//! connection is unshared or deleted. So the same check runs when a version is
//! written, when a paused responsibility is resumed, and again for every occurrence
//! before anything would be started. It reads the current state every time and
//! never a copy taken at creation.

use orbit_contracts::responsibility::{Party, ResponsibilitySpec};
use orbit_contracts::work_contract::Actor;
use orbit_domain::{AgentStatus, UserRole};
use orbit_security::Permission;
use orbit_store::StoreError;
use uuid::Uuid;

use crate::access::AccessScope;
use crate::error::ApiError;
use crate::state::AppState;

/// Why the owner may not have this version act now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denied {
    /// A stable reason, stored with a skipped occurrence.
    pub reason: &'static str,
    /// The camelCase path in the specification.
    pub field: &'static str,
    pub message: String,
}

fn denied(reason: &'static str, field: &'static str, message: impl Into<String>) -> Denied {
    Denied {
        reason,
        field,
        message: message.into(),
    }
}

/// `Ok(None)` when the thing is gone; an error only when storage failed.
fn found<T>(result: Result<T, StoreError>) -> Result<Option<T>, ApiError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(StoreError::NotFound(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Check the owner, the actor and every connection of `spec` against what is true
/// now. `Err` is a storage failure: nothing is known, and the caller tries again.
pub async fn authorize(
    state: &AppState,
    org_id: Uuid,
    spec: &ResponsibilitySpec,
) -> Result<Result<(), Denied>, ApiError> {
    authorize_owner(
        state,
        org_id,
        &Asked {
            tenant: spec.tenant,
            owner: spec.owner,
            actor: &spec.actor,
            connections: &spec.connections,
        },
    )
    .await
}

/// Who asks for work, and with what: the part of a responsibility's version or of a
/// one-off request that the owner's permissions decide.
pub struct Asked<'a> {
    pub tenant: Uuid,
    pub owner: Uuid,
    pub actor: &'a Actor,
    pub connections: &'a [Uuid],
}

/// Whether the owner may, now, have this actor work with these connections.
pub async fn authorize_owner(
    state: &AppState,
    org_id: Uuid,
    spec: &Asked<'_>,
) -> Result<Result<(), Denied>, ApiError> {
    if spec.tenant != org_id {
        return Ok(Err(denied(
            "another_organization",
            "tenant",
            "the responsibility names another organization",
        )));
    }
    let Some(owner) = found(state.store.get_user(org_id, spec.owner).await)? else {
        return Ok(Err(denied(
            "owner_lost",
            "owner",
            "the owner is not a user of this organization",
        )));
    };
    if owner.status != "active" {
        return Ok(Err(denied("owner_lost", "owner", "the owner is disabled")));
    }
    // The owner still holds the permission that creating a responsibility takes: a
    // role that was lowered, or a custom role that lost it or was removed, ends what
    // the owner's responsibilities may do.
    let may_schedule = match owner.role.parse::<UserRole>() {
        Ok(role) => Permission::allows(role, Permission::TriggersWrite),
        Err(_) => state
            .store
            .custom_role_permissions(org_id, &owner.role)
            .await?
            .is_some_and(|held| {
                held.iter()
                    .any(|scope| scope == Permission::TriggersWrite.as_str() || scope == "*")
            }),
    };
    if !may_schedule {
        return Ok(Err(denied(
            "permission_revoked",
            "owner",
            "the owner's role no longer allows scheduling work",
        )));
    }
    let access = AccessScope::load_for_user(state, org_id, spec.owner).await?;
    match &spec.actor {
        Actor::Agent { id } => {
            let Some(agent) = found(state.store.get_agent(org_id, *id).await)? else {
                return Ok(Err(denied(
                    "actor_missing",
                    "actor",
                    "the agent does not exist",
                )));
            };
            if !access.can_use(agent.owner_user_id, agent.owner_team_id, &agent.visibility) {
                return Ok(Err(denied(
                    "permission_revoked",
                    "actor",
                    "the owner may not use this agent",
                )));
            }
            if AgentStatus::parse(&agent.status) != Some(AgentStatus::Active) {
                return Ok(Err(denied(
                    "actor_inactive",
                    "actor",
                    "the agent is not active",
                )));
            }
        }
        Actor::Team { id } => {
            let Some(team) = found(state.store.get_agent_team(org_id, *id).await)? else {
                return Ok(Err(denied(
                    "actor_missing",
                    "actor",
                    "the agent team does not exist",
                )));
            };
            if !access.can_use(team.owner_user_id, team.owner_team_id, &team.visibility) {
                return Ok(Err(denied(
                    "permission_revoked",
                    "actor",
                    "the owner may not use this agent team",
                )));
            }
        }
    }
    for connection_id in spec.connections {
        let Some(connection) = found(state.store.get_connection(org_id, *connection_id).await)?
        else {
            return Ok(Err(denied(
                "connection_missing",
                "connections",
                format!("connection {connection_id} does not exist"),
            )));
        };
        if !access.can_use(
            connection.owner_user_id,
            connection.owner_team_id,
            &connection.visibility,
        ) {
            return Ok(Err(denied(
                "connection_revoked",
                "connections",
                format!("the owner may not use connection {connection_id}"),
            )));
        }
    }
    Ok(Ok(()))
}

/// Whether the people and teams to tell exist. Checked when a version is written;
/// nothing is sent to them yet.
pub async fn escalation_targets(
    state: &AppState,
    org_id: Uuid,
    spec: &ResponsibilitySpec,
) -> Result<Result<(), Denied>, ApiError> {
    for party in &spec.escalation.notify {
        let exists = match party {
            Party::User { id } => found(state.store.get_user(org_id, *id).await)?.is_some(),
            Party::Team { id } => found(state.store.get_access_team(org_id, *id).await)?.is_some(),
        };
        if !exists {
            return Ok(Err(denied(
                "escalation_target_missing",
                "escalation.notify",
                "name users and access teams of this organization",
            )));
        }
    }
    Ok(Ok(()))
}

/// Why this build starts nothing for an occurrence that passed every check.
pub const NOT_RUN: &str = "work_contracts_not_run";

/// What becomes of one occurrence of a responsibility: the reason it is skipped.
///
/// The checks run in the order a person would ask them: does the duty still stand,
/// is the frozen version readable, may its owner still do this. Only then comes the
/// honest last answer of this build: a responsibility's work is a work contract (ADR
/// 0023), and nothing runs one yet, because nothing enforces its permitted actions
/// for a run. Starting an ordinary run of the agent instead would give the run
/// everything the agent may do, which is more than the responsibility permits.
pub async fn occurrence_gate(
    state: &AppState,
    org_id: Uuid,
    id: Uuid,
    version: i32,
) -> Result<&'static str, ApiError> {
    Ok(occurrence_decision(state, org_id, id, version).await?.0)
}

/// [`occurrence_gate`], and the specification when every check passed.
pub async fn occurrence_decision(
    state: &AppState,
    org_id: Uuid,
    id: Uuid,
    version: i32,
) -> Result<(&'static str, Option<ResponsibilitySpec>), ApiError> {
    let reason = |reason: &'static str| Ok((reason, None));
    let Some(responsibility) = found(state.store.get_responsibility(org_id, id).await)? else {
        return reason("responsibility_missing");
    };
    match responsibility.state.as_str() {
        "active" => {}
        "paused" => return reason("responsibility_paused"),
        _ => return reason("responsibility_retired"),
    }
    let Some(frozen) = found(
        state
            .store
            .get_responsibility_version(org_id, id, version)
            .await,
    )?
    else {
        return reason("responsibility_version_missing");
    };
    let Ok(spec) = ResponsibilitySpec::parse(&frozen.spec) else {
        return reason("responsibility_unreadable");
    };
    if spec.digest() != frozen.digest {
        return reason("responsibility_unreadable");
    }
    if let Err(denied) = authorize(state, org_id, &spec).await? {
        return reason(denied.reason);
    }
    Ok((NOT_RUN, Some(spec)))
}

/// The work one occurrence stands for: one piece for each resource in scope, each
/// with the work contract of ADR 0023 checked. `None` when the specification does
/// not give one, which a stored version never does. `stored_reports` is the
/// installation's setting (`work_runs::stored_reports`).
pub fn occurrence_work(
    spec: &ResponsibilitySpec,
    responsibility: Uuid,
    version: i32,
    scheduled_at: chrono::DateTime<chrono::Utc>,
    stored_reports: bool,
) -> Option<Vec<orbit_store::responsibilities::OccurrenceWork>> {
    use orbit_contracts::work::WorkKey;
    use orbit_contracts::work_contract::{ResponsibilityRef, SourceRef};
    let source = SourceRef::Cadence {
        responsibility,
        occurrence: scheduled_at.to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
    };
    let named = ResponsibilityRef {
        id: responsibility,
        version: u32::try_from(version).ok()?,
    };
    spec.scopes()
        .into_iter()
        .map(|subject| {
            // The attempt is named when one starts (`work_runs`): none here.
            let contract = spec
                .occurrence(named.clone(), source.clone(), subject, Uuid::nil())
                .ok()?;
            Some(orbit_store::responsibilities::OccurrenceWork {
                key: WorkKey::of(contract.tenant, &contract.source, &contract.subject, None)
                    .ok()?,
                source_ref: serde_json::to_value(&contract.source).ok()?,
                subject: serde_json::to_value(&contract.subject).ok()?,
                title: spec.name.clone(),
                owner_user_id: spec.owner,
                // Work this build runs is queued with the occurrence's budget of
                // attempts; the rest is admitted and refused in the same step.
                attempts: crate::work_runs::runs(&contract, stored_reports)
                    .then(|| i32::from(spec.budgets.attempts_per_occurrence).max(1)),
            })
        })
        .collect()
}
