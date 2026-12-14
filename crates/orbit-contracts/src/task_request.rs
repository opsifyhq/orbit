//! A one-off task: work somebody asks for once, with no standing duty behind it
//! (#739, ADR 0026).
//!
//! It says what a responsibility's version says for one occurrence: who answers for
//! it, the agent or team that acts, the goal, the evidence, the actions permitted at
//! most, the connections, and how often and how long an attempt may run. It has no
//! cadence, no escalation and no history to keep: it happens once.
//!
//! The request is frozen when the work is admitted. Each attempt gets the work
//! contract of ADR 0023 from it ([`TaskRequest::contract`]), with a `manual` source
//! and no responsibility in its authority. What the requester may do is checked
//! again when an attempt starts.
//!
//! A request names things by id only. It holds no credential.

use orbit_domain::canonical_checksum;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::responsibility::SpecRefusal;
use crate::work_contract::{
    bounded, ActionSpec, Actor, Authority, EvidenceRequirement, GoalSpec, Refusal, SourceRef,
    SubjectRef, WorkContract, WORK_CONTRACT_VERSION,
};

pub const TASK_REQUEST_CONTRACT: u8 = 1;

/// One task, as asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskRequest {
    pub contract: u8,
    /// The organization. Every reference inside names this one.
    pub tenant: Uuid,
    pub name: String,
    /// Who asked, and who answers for it. Permissions are checked as this user's.
    pub requested_by: Uuid,
    pub actor: Actor,
    /// What it is about. Left out when it is about nothing outside ORBIT.
    #[serde(default = "nothing")]
    pub subject: SubjectRef,
    pub goal: GoalSpec,
    pub evidence: Vec<EvidenceRequirement>,
    /// The most an attempt may do.
    #[serde(default)]
    pub actions: Vec<ActionSpec>,
    /// The connections whose credentials may be used.
    #[serde(default)]
    pub connections: Vec<Uuid>,
    pub attempts: u8,
    pub minutes_per_attempt: u32,
}

fn nothing() -> SubjectRef {
    SubjectRef::None {}
}

fn invalid(field: &'static str, reason: impl Into<String>) -> SpecRefusal {
    SpecRefusal::Invalid {
        field,
        reason: reason.into(),
    }
}

impl TaskRequest {
    /// Read a request. The contract version is looked at first, so a later one is
    /// refused as unsupported and not as malformed.
    pub fn parse(value: &Value) -> Result<Self, SpecRefusal> {
        match value.get("contract").and_then(Value::as_u64) {
            Some(version) if version == u64::from(TASK_REQUEST_CONTRACT) => {}
            Some(version) => {
                return Err(SpecRefusal::Unsupported(format!(
                    "task request contract {version}"
                )))
            }
            None => return Err(SpecRefusal::Malformed("no contract version".into())),
        }
        let request: Self = serde_json::from_value(value.clone())
            .map_err(|error| SpecRefusal::Malformed(bounded(&error.to_string())))?;
        request.validate()?;
        Ok(request)
    }

    pub fn validate(&self) -> Result<(), SpecRefusal> {
        if self.contract != TASK_REQUEST_CONTRACT {
            return Err(SpecRefusal::Unsupported(format!(
                "task request contract {}",
                self.contract
            )));
        }
        if self.name.trim().is_empty()
            || self.name.chars().count() > 120
            || self.name.chars().any(char::is_control)
            || self.name.trim() != self.name
        {
            return Err(invalid(
                "name",
                "give the task a name of at most 120 characters, without spaces around it",
            ));
        }
        if !(1..=10).contains(&self.attempts) {
            return Err(invalid("attempts", "allow between one and ten attempts"));
        }
        if !(1..=1440).contains(&self.minutes_per_attempt) {
            return Err(invalid(
                "minutesPerAttempt",
                "allow an attempt between one minute and one day",
            ));
        }
        // What an attempt would be given must be a work contract ADR 0023 accepts.
        self.contract(Uuid::nil())
            .validate()
            .map_err(|refusal| match refusal {
                Refusal::UnsupportedVersion(what) => SpecRefusal::Unsupported(what),
                Refusal::Unsupported { what, value } => {
                    SpecRefusal::Unsupported(format!("{what} {value}"))
                }
                other => invalid("goal", other.to_string()),
            })
    }

    /// What started it: the person who asked.
    pub fn source(&self) -> SourceRef {
        SourceRef::Manual {
            requested_by: self.requested_by,
        }
    }

    /// The work contract of one attempt. Its authority names no responsibility.
    pub fn contract(&self, attempt: Uuid) -> WorkContract {
        WorkContract {
            version: WORK_CONTRACT_VERSION,
            tenant: self.tenant,
            source: self.source(),
            subject: self.subject.clone(),
            goal: self.goal.clone(),
            evidence: self.evidence.clone(),
            actions: self.actions.clone(),
            authority: Authority {
                tenant: self.tenant,
                owner: self.requested_by,
                actor: self.actor.clone(),
                responsibility: None,
                connections: self.connections.clone(),
            },
            attempt,
        }
    }

    /// What identifies the request's content. The same key with another digest is
    /// another request, not the same one asked twice.
    pub fn digest(&self) -> String {
        canonical_checksum(self)
    }
}
