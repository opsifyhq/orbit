//! A responsibility: a standing duty that somebody owns (#738, ADR 0025).
//!
//! A saved agent or a schedule does not say who answers for an ongoing duty, what it
//! covers, or what it may do. A responsibility does: an owner, the agent or team that
//! acts, the resources in scope, a goal, the actions permitted at most, when it
//! occurs, and what happens when it goes wrong.
//!
//! It is versioned. A version is never changed; an edit is a new version. Each
//! occurrence freezes the version that was current when it was claimed, and
//! [`ResponsibilitySpec::occurrence`] turns that version into the work contract of
//! ADR 0023, with the responsibility and its version in the contract's authority.
//!
//! A specification names things by id only. It holds no credential, no address of a
//! connection and no token: secrets stay in connections.
//!
//! An occurrence is admitted as work. This build runs the contracts
//! `work_contract::Support::of_this_build` names and closes other work with
//! `work_contract::NOT_RUN`.

use std::collections::BTreeSet;

use orbit_domain::canonical_checksum;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::work_contract::{
    bounded, ActionSpec, Actor, Authority, EvidenceRequirement, GoalSpec, Refusal,
    ResponsibilityRef, SourceRef, SubjectRef, WorkContract, WORK_CONTRACT_VERSION,
};

pub const RESPONSIBILITY_CONTRACT: u8 = 1;

pub const MAX_SUBJECTS: usize = 32;
pub const MAX_ESCALATION_TARGETS: usize = 8;

/// When a responsibility occurs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum Occurs {
    /// On a schedule: a cron expression in an IANA time zone (UTC when left out).
    Cadence {
        cron: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
    /// When a source of observations opens work (ADR 0024). Stored and validated;
    /// no source exists yet, so such a responsibility cannot occur in this build.
    Source { source: Uuid },
}

/// Frozen admission and execution limits. A day is the scheduled local date
/// in this version's cadence timezone (UTC by default). Count each admitted
/// occurrence once across versions, independent of scopes and retries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Budgets {
    pub attempts_per_occurrence: u8,
    pub minutes_per_attempt: u32,
    pub occurrences_per_day: u32,
}

/// Somebody to tell. A user or an access team of the same organization.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Party {
    User { id: Uuid },
    Team { id: Uuid },
}

/// Who is told, and after how many occurrences in a row that did not meet the goal.
/// Stored with every version; nothing sends an escalation yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Escalation {
    pub after_failures: u8,
    pub notify: Vec<Party>,
}

/// How long the history of occurrences is kept. Stored with every version; nothing
/// removes history yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Retention {
    pub history_days: u32,
}

/// One version of a responsibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResponsibilitySpec {
    pub contract: u8,
    /// The organization. Every reference inside names this one.
    pub tenant: Uuid,
    pub name: String,
    /// The user who answers for it. Permissions are checked as this user's.
    pub owner: Uuid,
    pub actor: Actor,
    /// What the duty covers. Empty when it is about nothing outside ORBIT, as a
    /// report is. An occurrence is about exactly one of them.
    pub subjects: Vec<SubjectRef>,
    pub goal: GoalSpec,
    pub evidence: Vec<EvidenceRequirement>,
    /// The most an occurrence may do. Never widens what the actor may do anyway.
    pub actions: Vec<ActionSpec>,
    /// Connections whose credentials an occurrence may use, by id.
    pub connections: Vec<Uuid>,
    pub occurs: Occurs,
    pub budgets: Budgets,
    pub escalation: Escalation,
    pub retention: Retention,
}

/// Why a specification is not one of this contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecRefusal {
    /// A build that knows more could accept it.
    Unsupported(String),
    Malformed(String),
    /// `field` is the camelCase path of what is wrong.
    Invalid {
        field: &'static str,
        reason: String,
    },
}

impl SpecRefusal {
    pub fn field(&self) -> &'static str {
        match self {
            Self::Unsupported(_) => "contract",
            Self::Malformed(_) => "",
            Self::Invalid { field, .. } => field,
        }
    }
}

impl std::fmt::Display for SpecRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "not supported by this build: {what}"),
            Self::Malformed(detail) => write!(f, "the responsibility does not parse: {detail}"),
            Self::Invalid { reason, .. } => f.write_str(reason),
        }
    }
}

fn invalid(field: &'static str, reason: impl Into<String>) -> SpecRefusal {
    SpecRefusal::Invalid {
        field,
        reason: reason.into(),
    }
}

impl ResponsibilitySpec {
    /// Read a specification. The contract version is looked at first, so a later one
    /// is refused as unsupported and not as malformed.
    pub fn parse(value: &Value) -> Result<Self, SpecRefusal> {
        match value.get("contract").and_then(Value::as_u64) {
            Some(version) if version == u64::from(RESPONSIBILITY_CONTRACT) => {}
            Some(version) => {
                return Err(SpecRefusal::Unsupported(format!(
                    "responsibility contract {version}"
                )))
            }
            None => return Err(SpecRefusal::Malformed("no contract version".into())),
        }
        let spec: Self = serde_json::from_value(value.clone())
            .map_err(|error| SpecRefusal::Malformed(bounded(&error.to_string())))?;
        spec.validate()?;
        Ok(spec)
    }

    /// The subjects an occurrence can be about: each one named, or nothing.
    pub fn scopes(&self) -> Vec<SubjectRef> {
        if self.subjects.is_empty() {
            vec![SubjectRef::None {}]
        } else {
            self.subjects.clone()
        }
    }

    pub fn validate(&self) -> Result<(), SpecRefusal> {
        if self.contract != RESPONSIBILITY_CONTRACT {
            return Err(SpecRefusal::Unsupported(format!(
                "responsibility contract {}",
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
                "give the responsibility a name of at most 120 characters, without spaces around it",
            ));
        }
        if self.subjects.len() > MAX_SUBJECTS {
            return Err(invalid("subjects", "name thirty-two resources at most"));
        }
        if self
            .subjects
            .iter()
            .any(|subject| matches!(subject, SubjectRef::None {}))
        {
            return Err(invalid(
                "subjects",
                "leave the list empty when the duty is about nothing outside ORBIT",
            ));
        }
        for (index, subject) in self.subjects.iter().enumerate() {
            if self.subjects[..index]
                .iter()
                .any(|earlier| earlier.same(subject) != orbit_domain::work::Sameness::Different)
            {
                return Err(invalid("subjects", "name each resource once"));
            }
        }
        match &self.occurs {
            Occurs::Cadence { cron, timezone } => {
                // Frozen versions are parsed again when an occurrence runs, so this also
                // accepts the seconds and year fields older validation stored; they run
                // at most once a minute (`orbit_domain::next_occurrence`).
                if let Some(issue) =
                    orbit_domain::stored_schedule_issues(cron, timezone.as_deref(), "occurs.")
                        .into_iter()
                        .next()
                {
                    return Err(invalid("occurs", issue.message));
                }
            }
            Occurs::Source { .. } => {}
        }
        let Budgets {
            attempts_per_occurrence,
            minutes_per_attempt,
            occurrences_per_day,
        } = self.budgets;
        if !(1..=10).contains(&attempts_per_occurrence) {
            return Err(invalid(
                "budgets.attemptsPerOccurrence",
                "allow between one and ten attempts for an occurrence",
            ));
        }
        if !(1..=1440).contains(&minutes_per_attempt) {
            return Err(invalid(
                "budgets.minutesPerAttempt",
                "allow an attempt between one minute and one day",
            ));
        }
        if !(1..=1440).contains(&occurrences_per_day) {
            return Err(invalid(
                "budgets.occurrencesPerDay",
                "allow between one and 1440 occurrences a day",
            ));
        }
        if !(1..=20).contains(&self.escalation.after_failures) {
            return Err(invalid(
                "escalation.afterFailures",
                "escalate after between one and twenty failures",
            ));
        }
        let notify = &self.escalation.notify;
        if notify.is_empty()
            || notify.len() > MAX_ESCALATION_TARGETS
            || notify.iter().collect::<BTreeSet<_>>().len() != notify.len()
        {
            return Err(invalid(
                "escalation.notify",
                "name between one and eight people or teams to tell, each once",
            ));
        }
        if !(1..=3650).contains(&self.retention.history_days) {
            return Err(invalid(
                "retention.historyDays",
                "keep history between one day and ten years",
            ));
        }
        // Everything an occurrence would freeze must be a work contract ADR 0023
        // accepts, for every resource in scope.
        for subject in self.scopes() {
            self.contract_for(
                ResponsibilityRef {
                    id: Uuid::nil(),
                    version: 1,
                },
                self.probe_source(),
                subject,
                Uuid::nil(),
            )
            .validate()
            .map_err(|refusal| match refusal {
                Refusal::UnsupportedVersion(what) => SpecRefusal::Unsupported(what),
                Refusal::Unsupported { what, value } => {
                    SpecRefusal::Unsupported(format!("{what} {value}"))
                }
                other => invalid("goal", other.to_string()),
            })?;
        }
        Ok(())
    }

    /// A source of the right kind for validation. Its ids mean nothing.
    fn probe_source(&self) -> SourceRef {
        match &self.occurs {
            Occurs::Cadence { .. } => SourceRef::Cadence {
                responsibility: Uuid::nil(),
                occurrence: "2026-01-01T00:00:00Z".into(),
            },
            Occurs::Source { source } => SourceRef::Event {
                source: *source,
                occurrence: "probe".into(),
            },
        }
    }

    fn contract_for(
        &self,
        responsibility: ResponsibilityRef,
        source: SourceRef,
        subject: SubjectRef,
        attempt: Uuid,
    ) -> WorkContract {
        WorkContract {
            version: WORK_CONTRACT_VERSION,
            tenant: self.tenant,
            source,
            subject,
            goal: self.goal.clone(),
            evidence: self.evidence.clone(),
            actions: self.actions.clone(),
            authority: Authority {
                tenant: self.tenant,
                owner: self.owner,
                actor: self.actor.clone(),
                responsibility: Some(responsibility),
                connections: self.connections.clone(),
            },
            attempt,
        }
    }

    /// The work contract of one occurrence of this version: what is frozen. `subject`
    /// must be one of the resources in scope (or nothing, when none is named), and
    /// `source` the configured event source or this responsibility’s cadence.
    pub fn occurrence(
        &self,
        responsibility: ResponsibilityRef,
        source: SourceRef,
        subject: SubjectRef,
        attempt: Uuid,
    ) -> Result<WorkContract, SpecRefusal> {
        if responsibility.version == 0 {
            return Err(invalid("version", "a responsibility's version starts at 1"));
        }
        if let SourceRef::Cadence {
            responsibility: named,
            ..
        } = &source
        {
            if *named != responsibility.id {
                return Err(invalid(
                    "occurs",
                    "the occurrence comes from another responsibility's cadence",
                ));
            }
        }
        if let (Occurs::Source { source: expected }, SourceRef::Event { source: actual, .. }) =
            (&self.occurs, &source)
        {
            if actual != expected {
                return Err(invalid(
                    "occurs",
                    "the occurrence names a different event source",
                ));
            }
        }
        if source.kind() != self.probe_source().kind() {
            return Err(invalid(
                "occurs",
                "the occurrence does not come from what this responsibility occurs by",
            ));
        }
        if !self.scopes().iter().any(|scope| {
            // Equality of UIDs establishes identity. An occurrence cannot use
            // those UIDs to redirect a read to another Kubernetes path.
            if let (
                SubjectRef::ClusterResource { resource: allowed },
                SubjectRef::ClusterResource { resource: actual },
            ) = (scope, &subject)
            {
                if (
                    allowed.namespace.as_ref(),
                    &allowed.group,
                    &allowed.kind,
                    &allowed.name,
                ) != (
                    actual.namespace.as_ref(),
                    &actual.group,
                    &actual.kind,
                    &actual.name,
                ) {
                    return false;
                }
            }
            scope.same(&subject) == orbit_domain::work::Sameness::Same
        }) {
            return Err(invalid(
                "subjects",
                "the occurrence is about a resource outside this responsibility's scope",
            ));
        }
        let contract = self.contract_for(responsibility, source, subject, attempt);
        contract
            .validate()
            .map_err(|refusal| invalid("goal", refusal.to_string()))?;
        Ok(contract)
    }

    /// What identifies this version's content. Two versions with the same digest say
    /// the same.
    pub fn digest(&self) -> String {
        canonical_checksum(self)
    }

    pub fn cadence(&self) -> Option<(&str, Option<&str>)> {
        match &self.occurs {
            Occurs::Cadence { cron, timezone } => Some((cron, timezone.as_deref())),
            Occurs::Source { .. } => None,
        }
    }
}
