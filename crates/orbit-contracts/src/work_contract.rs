//! Work that does not have to be a change in a repository. See ADR 0023.
//!
//! A [`WorkContract`] says, for one attempt: whose it is (tenant), what started it
//! (source), what it is about (subject), what is expected (goal), what counts as
//! proof (evidence), what may be done (actions) and on whose behalf (authority).
//! It is a new record beside the delivery contracts of ADR 0019 and ADR 0020, which
//! stay as they are stored. Code-host work can be read as a work contract
//! ([`WorkContract::of_binding`], [`WorkContract::of_v1`]); that reading changes no
//! stored record and grants nothing.
//!
//! This module holds types and rules only. [`Support::of_this_build`] lists what the
//! control plane can run and decide.
use crate::binding::{DeliveryBinding, Goal, V1Binding};
use orbit_domain::canonical_checksum;
use orbit_domain::work::{IdentityStrength, Sameness, WorkItemRef};
use orbit_domain::CapabilityEffect;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const WORK_CONTRACT_VERSION: u8 = 1;

/// The key of a run's input that holds its work contract.
pub const RUN_INPUT_KEY: &str = "workContract";

/// What a reader answers for a run whose work contract it does not run: every reader of a
/// delivery contract, and [`admit`] for a contract outside [`Support::of_this_build`].
pub const NOT_RUN: &str = "this build does not run work contracts";

/// A contract is small: it names things, it does not carry them.
pub const MAX_CONTRACT_BYTES: usize = 16 * 1024;
const MAX_EVIDENCE: usize = 16;
const MAX_ACTIONS: usize = 32;
const MAX_CONNECTIONS: usize = 16;

/// One attempt at one piece of work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkContract {
    pub version: u8,
    /// The organization. Every reference inside that names a tenant names this one.
    pub tenant: Uuid,
    pub source: SourceRef,
    pub subject: SubjectRef,
    pub goal: GoalSpec,
    /// What has to be shown before the goal counts as met. Each entry names one of
    /// the platform's evaluators; the contract carries no code and no command.
    pub evidence: Vec<EvidenceRequirement>,
    /// The most the attempt may do. Whether an action runs, and whether a person is
    /// asked first, is decided by the platform when it is called
    /// (`orbit_domain::evaluate_capability`), never by this list alone.
    pub actions: Vec<ActionSpec>,
    pub authority: Authority,
    /// The run that is this attempt.
    pub attempt: Uuid,
}

/// What started the work. It is not what the work is about: two sources can point at
/// one subject, and a schedule has no subject of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceRef {
    /// A person asked for it once.
    Manual {
        #[serde(rename = "requestedBy")]
        requested_by: Uuid,
    },
    /// One occurrence of a schedule: the trigger and the time it was due (RFC 3339).
    Schedule { trigger: Uuid, occurrence: String },
    /// One time a responsibility's own cadence came due (RFC 3339). A responsibility
    /// has no trigger (ADR 0025): the responsibility is the source, and the
    /// contract's authority names the same one.
    Cadence {
        responsibility: Uuid,
        occurrence: String,
    },
    /// An item of a team's queue, as a work source offered it.
    Queue {
        item: Uuid,
        #[serde(rename = "externalKey")]
        external_key: String,
    },
    /// One occurrence from an event source. What an occurrence key is, and how it is
    /// acknowledged, belongs to the source contract (#568); here it is a bounded name.
    Event { source: Uuid, occurrence: String },
}

impl SourceRef {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Manual { .. } => "manual",
            Self::Schedule { .. } => "schedule",
            Self::Cadence { .. } => "cadence",
            Self::Queue { .. } => "queue",
            Self::Event { .. } => "event",
        }
    }

    fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Manual { .. } => Ok(()),
            Self::Schedule { occurrence, .. } | Self::Cadence { occurrence, .. } => {
                chrono::DateTime::parse_from_rfc3339(occurrence)
                    .map(|_| ())
                    .map_err(|_| "a schedule's occurrence is a time (RFC 3339)")
            }
            Self::Queue { external_key, .. } => name(external_key, 300, "the queue item's key"),
            Self::Event { occurrence, .. } => name(occurrence, 300, "the occurrence key"),
        }
    }
}

/// What the work is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectRef {
    /// Nothing outside ORBIT: a report is about its own contents.
    None {},
    /// An issue on a code host, with the identity of ADR 0020.
    CodeHostItem { item: WorkItemRef },
    /// An object in a Kubernetes cluster.
    ClusterResource { resource: ClusterResourceRef },
}

impl SubjectRef {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::None {} => "none",
            Self::CodeHostItem { .. } => "code_host_item",
            Self::ClusterResource { .. } => "cluster_resource",
        }
    }

    /// The tenant a nested reference names, when it names one.
    fn tenant(&self) -> Option<Uuid> {
        match self {
            Self::None {} => None,
            Self::CodeHostItem { item } => Some(item.tenant),
            Self::ClusterResource { resource } => Some(resource.tenant),
        }
    }

    /// Whether the subject is named by something that survives a rename or a
    /// recreation. `None` for a subject that names nothing outside ORBIT.
    pub fn strength(&self) -> Option<IdentityStrength> {
        match self {
            Self::None {} => None,
            Self::CodeHostItem { item } => Some(item.repository.strength()),
            Self::ClusterResource { resource } => Some(resource.strength()),
        }
    }

    /// What identifies the subject for `tenant`, as one string. A rename or a new
    /// address does not change it. `WorkContract::resource_digest` is this.
    pub fn resource_digest(&self, tenant: Uuid) -> String {
        canonical_checksum(&(tenant, self.identity()))
    }

    /// What the subject is, without how it is addressed: a repository's path and a
    /// cluster's address are left out wherever a stable id is known, so a rename or a
    /// new address is not another subject. Where no id is known the place is all
    /// there is, and it is what identifies.
    fn identity(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Self::None {} => json!({"kind": "none"}),
            Self::CodeHostItem { item } => {
                let repository = &item.repository;
                let named = match repository.id {
                    Some(id) => json!({"id": id}),
                    None => json!({"path": repository.path.to_ascii_lowercase()}),
                };
                json!({"kind": "code_host_item", "instance": repository.instance,
                    "repository": named, "issue": item.issue})
            }
            Self::ClusterResource { resource } => {
                let cluster = match &resource.cluster.uid {
                    Some(uid) => json!({"uid": uid}),
                    None => json!({"server": resource.cluster.server}),
                };
                let object = match (&resource.cluster.uid, &resource.uid) {
                    (Some(_), Some(uid)) => json!({"uid": uid}),
                    _ => json!({"namespace": resource.namespace, "group": resource.group,
                        "kind": resource.kind, "name": resource.name, "uid": resource.uid}),
                };
                json!({"kind": "cluster_resource", "cluster": cluster, "object": object})
            }
        }
    }

    pub fn same(&self, other: &Self) -> Sameness {
        match (self, other) {
            (Self::None {}, Self::None {}) => Sameness::Same,
            (Self::CodeHostItem { item: a }, Self::CodeHostItem { item: b }) => a.same(b),
            (Self::ClusterResource { resource: a }, Self::ClusterResource { resource: b }) => {
                a.same(b)
            }
            _ => Sameness::Different,
        }
    }
}

/// A cluster, by the address it is reached at and, when it was read, the UID of its
/// `kube-system` namespace. The address is how to reach it; the UID is which one it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClusterRef {
    pub server: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
}

/// One object in a cluster. Namespace, kind and name say where it is; `uid` says
/// which object it is. An object deleted and created again under the same name has
/// another `uid` and is another object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClusterResourceRef {
    pub tenant: Uuid,
    pub cluster: ClusterRef,
    /// Absent for a cluster-scoped object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// The API group; empty for the core group.
    pub group: String,
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
}

impl ClusterResourceRef {
    fn validate(&self) -> Result<(), &'static str> {
        let server = self
            .cluster
            .server
            .strip_prefix("https://")
            .ok_or("a cluster is reached over https")?;
        if server.is_empty()
            || server.len() > 253
            || !server
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-.:[]".contains(&b))
        {
            return Err("name the cluster by scheme, host and port only");
        }
        let dns = |value: &str, max: usize| {
            !value.is_empty()
                && value.len() <= max
                && value
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.".contains(&b))
        };
        let uid = |value: &Option<String>| {
            value.as_deref().is_none_or(|v| {
                (1..=64).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
            })
        };
        if !uid(&self.cluster.uid) || !uid(&self.uid) {
            return Err("a Kubernetes UID is hexadecimal with dashes");
        }
        if self.namespace.as_deref().is_some_and(|ns| !dns(ns, 63)) {
            return Err("use a namespace Kubernetes can have");
        }
        if !self.group.is_empty() && !dns(&self.group, 253) {
            return Err("use an API group Kubernetes can have");
        }
        if self.kind.is_empty()
            || self.kind.len() > 63
            || !self.kind.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err("use a kind Kubernetes can have");
        }
        if !dns(&self.name, 253) {
            return Err("use an object name Kubernetes can have");
        }
        Ok(())
    }

    pub fn strength(&self) -> IdentityStrength {
        if self.cluster.uid.is_some() && self.uid.is_some() {
            IdentityStrength::Stable
        } else {
            IdentityStrength::PathOnly
        }
    }

    /// Two UIDs decide. Without both, objects at different places are different and
    /// objects at the same place are not known to be the same: the name does not say
    /// whether the object was created again in between.
    pub fn same(&self, other: &Self) -> Sameness {
        if self.tenant != other.tenant {
            return Sameness::Different;
        }
        match (&self.cluster.uid, &other.cluster.uid) {
            (Some(a), Some(b)) if a != b => return Sameness::Different,
            (Some(_), Some(_)) => {}
            _ if self.cluster.server != other.cluster.server => return Sameness::Unknown,
            _ => {}
        }
        match (&self.uid, &other.uid) {
            (Some(a), Some(b)) if a == b => {
                if self.cluster.uid.is_some() && other.cluster.uid.is_some() {
                    Sameness::Same
                } else {
                    Sameness::Unknown
                }
            }
            (Some(_), Some(_)) => Sameness::Different,
            _ if (&self.namespace, &self.group, &self.kind, &self.name)
                != (&other.namespace, &other.group, &other.kind, &other.name) =>
            {
                Sameness::Different
            }
            _ => Sameness::Unknown,
        }
    }
}

/// What is expected. Each kind has its own bounded parameters; there is no free-form
/// goal. A kind this build does not know is refused before anything is parsed further.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoalSpec {
    /// A document with these sections about the last `windowHours`.
    Report {
        title: String,
        sections: Vec<String>,
        #[serde(rename = "windowHours")]
        window_hours: u32,
    },
    /// An answer to one question about the subject's health, from reads only.
    HealthInvestigation {
        question: String,
        #[serde(rename = "maxFindings")]
        max_findings: u8,
    },
    /// One named action on the subject, within limits, after a person approved it.
    ApprovedRecovery {
        action: String,
        limits: BTreeMap<String, i64>,
    },
    /// A goal on a code host, exactly as ADR 0020 defines it.
    Code { goal: Goal },
}

impl GoalSpec {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Report { .. } => "report",
            Self::HealthInvestigation { .. } => "health_investigation",
            Self::ApprovedRecovery { .. } => "approved_recovery",
            Self::Code { .. } => "code",
        }
    }

    /// What a run is asked to make for this goal, when the goal alone says it.
    /// [`WorkContract::task`] adds where the result goes.
    ///
    /// A contract carries no free-form instruction, so the text is derived from the
    /// goal's bounded fields and from nothing else: the same goal always gives the
    /// same task. It tells the agent what to produce. It grants nothing; what the run
    /// may do is decided from the contract's actions, not from these words.
    fn task(&self) -> Option<String> {
        match self {
            Self::Report {
                title,
                sections,
                window_hours,
            } => {
                let mut task = format!(
                    "Write the report \"{title}\" about the last {window_hours} hours.\n\n\
                     Use exactly these sections, in this order, each under its own heading:\n"
                );
                for (index, section) in sections.iter().enumerate() {
                    task.push_str(&format!("{}. {section}\n", index + 1));
                }
                task.push_str(
                    "\nReport only what you read during this run and say where a section has \
                     nothing to report. Change nothing: this run may only read.",
                );
                Some(task)
            }
            _ => None,
        }
    }
}

/// The platform's evaluators. The list is closed: a contract names one of these or is
/// refused. None of them runs anything a user supplied, and none of them reads what
/// the agent said about its own work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Evaluator {
    /// The delivery evaluator for code goals (`orbit_domain::completion`).
    #[serde(rename = "code_delivery.v1")]
    CodeDelivery,
    /// The control plane stored an artifact of the expected type for this attempt.
    #[serde(rename = "artifact_stored.v1")]
    ArtifactStored,
    /// The control plane delivered an output and holds the receiver's answer.
    #[serde(rename = "output_delivered.v1")]
    OutputDelivered,
    /// A person other than the requester decided the approval for exactly this action.
    #[serde(rename = "approval_recorded.v1")]
    ApprovalRecorded,
    /// The broker's receipt for a write it made for this attempt.
    #[serde(rename = "effect_receipt.v1")]
    EffectReceipt,
    /// The control plane read the subject itself, with its own request.
    #[serde(rename = "resource_read.v1")]
    ResourceRead,
}

/// Who produces the evidence an evaluator reads. Never the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceParty {
    ControlPlane,
    Broker,
}

impl Evaluator {
    pub const ALL: [Self; 6] = [
        Self::CodeDelivery,
        Self::ArtifactStored,
        Self::OutputDelivered,
        Self::ApprovalRecorded,
        Self::EffectReceipt,
        Self::ResourceRead,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CodeDelivery => "code_delivery.v1",
            Self::ArtifactStored => "artifact_stored.v1",
            Self::OutputDelivered => "output_delivered.v1",
            Self::ApprovalRecorded => "approval_recorded.v1",
            Self::EffectReceipt => "effect_receipt.v1",
            Self::ResourceRead => "resource_read.v1",
        }
    }

    pub fn produced_by(self) -> EvidenceParty {
        match self {
            Self::EffectReceipt => EvidenceParty::Broker,
            _ => EvidenceParty::ControlPlane,
        }
    }

    /// Whether the evaluator looks at the outside system after the fact, instead of
    /// at a record of what was sent to it.
    pub fn reads_back(self) -> bool {
        matches!(self, Self::CodeDelivery | Self::ResourceRead)
    }
}

/// One thing that has to be shown, by its stable name and the evaluator that decides it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvidenceRequirement {
    pub id: String,
    pub evaluator: Evaluator,
}

/// One connector capability the attempt may call, with the effect the connector's
/// manifest gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionSpec {
    /// `connector.capability`, as in the connector's manifest.
    pub capability: String,
    pub effect: CapabilityEffect,
    /// The contract itself demands a person's approval, whatever the autonomy level.
    pub approval_required: bool,
}

/// On whose behalf the attempt runs. It is not the work: the same subject and goal
/// under another owner, another agent or another credential is the same work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Authority {
    pub tenant: Uuid,
    /// The person who answers for the work.
    pub owner: Uuid,
    pub actor: Actor,
    /// The standing duty this is an occurrence of, frozen at a version (#738). Absent
    /// for a one-off task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub responsibility: Option<ResponsibilityRef>,
    /// The connections whose credentials may be used. They name credentials, never
    /// the subject.
    pub connections: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Actor {
    Agent { id: Uuid },
    Team { id: Uuid },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResponsibilityRef {
    pub id: Uuid,
    pub version: u32,
}

/// Why a contract is not accepted. `Unsupported*` means a build that knows more could
/// accept it; the others mean the contract itself is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    UnsupportedVersion(String),
    Unsupported { what: &'static str, value: String },
    Malformed(String),
    CrossTenant(&'static str),
    Invalid(&'static str),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedVersion(version) => {
                write!(
                    f,
                    "work contract version {version} is not supported by this build"
                )
            }
            Self::Unsupported { what, value } => {
                write!(f, "the {what} '{value}' is not supported by this build")
            }
            Self::Malformed(detail) => write!(f, "the work contract does not parse: {detail}"),
            Self::CrossTenant(what) => write!(f, "{what} belongs to another organization"),
            Self::Invalid(reason) => f.write_str(reason),
        }
    }
}

/// What a build accepts. Declared, never inferred from a version string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Support {
    pub versions: BTreeSet<u8>,
    pub goals: BTreeSet<&'static str>,
    pub subjects: BTreeSet<&'static str>,
    pub sources: BTreeSet<&'static str>,
    pub evaluators: BTreeSet<Evaluator>,
}

impl Support {
    /// Everything version 1 of the contract defines. For reading and checking
    /// contracts; it does not say that anything runs them.
    pub fn of_contract_v1() -> Self {
        Self {
            versions: BTreeSet::from([WORK_CONTRACT_VERSION]),
            goals: BTreeSet::from([
                "report",
                "health_investigation",
                "approved_recovery",
                "code",
            ]),
            subjects: BTreeSet::from(["none", "code_host_item", "cluster_resource"]),
            sources: BTreeSet::from(["manual", "schedule", "cadence", "queue", "event"]),
            evaluators: BTreeSet::from(Evaluator::ALL),
        }
    }

    /// What this build can run from a work contract and decide: a report made on a
    /// responsibility's cadence or asked for once
    /// (`crate::task_request::TaskRequest`), whose evidence is a delivered output
    /// (#739), its stored artifact (#740) or both. Whether a report that requires
    /// `artifact_stored.v1` is *started* is the installation's setting, which the
    /// control plane reads; a run that was started is decided whatever the setting
    /// says by then. Code-host work still runs
    /// from its delivery contract (ADR 0019, ADR 0020). Goal kinds are added here by
    /// the change that makes them run, with its tests.
    pub fn of_this_build() -> Self {
        Self {
            versions: BTreeSet::from([WORK_CONTRACT_VERSION]),
            goals: BTreeSet::from(["report"]),
            subjects: BTreeSet::from(["none"]),
            sources: BTreeSet::from(["cadence", "manual"]),
            evaluators: BTreeSet::from([Evaluator::OutputDelivered, Evaluator::ArtifactStored]),
        }
    }
}

/// Read a contract and decide whether this build accepts it. Order matters: version
/// first, then every name the build must know, then the shape, then the rules. A
/// newer contract is therefore refused as unsupported, not as broken.
pub fn admit(value: &serde_json::Value, support: &Support) -> Result<WorkContract, Refusal> {
    let malformed = |what: &str| Refusal::Malformed(what.to_owned());
    if !value.is_object() {
        return Err(malformed("not an object"));
    }
    if serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len()) > MAX_CONTRACT_BYTES {
        return Err(Refusal::Invalid("a work contract is at most 16 KiB"));
    }
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| malformed("no version"))?;
    if !u8::try_from(version).is_ok_and(|v| support.versions.contains(&v)) {
        return Err(Refusal::UnsupportedVersion(version.to_string()));
    }
    let kind = |field: &'static str, known: &BTreeSet<&'static str>| {
        let name = value
            .pointer(&format!("/{field}/kind"))
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Refusal::Malformed(format!("no {field} kind")))?;
        if known.contains(name) {
            Ok(())
        } else {
            Err(Refusal::Unsupported {
                what: field,
                value: bounded(name),
            })
        }
    };
    kind("goal", &support.goals)?;
    kind("subject", &support.subjects)?;
    kind("source", &support.sources)?;
    let known: BTreeSet<&str> = support.evaluators.iter().map(|e| e.as_str()).collect();
    for entry in value
        .get("evidence")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| malformed("no evidence list"))?
    {
        let name = entry
            .get("evaluator")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| malformed("an evidence entry names no evaluator"))?;
        if !known.contains(name) {
            return Err(Refusal::Unsupported {
                what: "evaluator",
                value: bounded(name),
            });
        }
    }
    let contract: WorkContract = serde_json::from_value(value.clone())
        .map_err(|error| Refusal::Malformed(bounded(&error.to_string())))?;
    contract.validate()?;
    Ok(contract)
}

impl WorkContract {
    /// Whether `evaluator` is among the evidence the contract requires.
    pub fn requires(&self, evaluator: Evaluator) -> bool {
        self.evidence.iter().any(|r| r.evaluator == evaluator)
    }

    /// The task its run is given, when the goal alone says what to do: what to make,
    /// and where the answer goes. Derived from the contract and nothing else.
    pub fn task(&self) -> Option<String> {
        let mut task = self.goal.task()?;
        task.push_str(if self.requires(Evaluator::OutputDelivered) {
            " Your final answer is the report; it is delivered as written."
        } else {
            " Your final answer is the report."
        });
        let stored = crate::artifact::contract_artifacts(self);
        if !stored.is_empty() {
            let names: Vec<String> = stored.iter().map(|a| format!("'{}'", a.name)).collect();
            task.push_str(&format!(
                " Before that, store the same report as the artifact {}.",
                names.join(" and ")
            ));
        }
        Some(task)
    }

    /// The rules a contract of this version keeps, whatever build reads it.
    pub fn validate(&self) -> Result<(), Refusal> {
        let invalid = Refusal::Invalid;
        if self.version != WORK_CONTRACT_VERSION {
            return Err(Refusal::UnsupportedVersion(self.version.to_string()));
        }
        // One tenant throughout.
        if self.subject.tenant().is_some_and(|t| t != self.tenant) {
            return Err(Refusal::CrossTenant("the subject"));
        }
        if self.authority.tenant != self.tenant {
            return Err(Refusal::CrossTenant("the authority"));
        }
        self.source.validate().map_err(invalid)?;
        if let SubjectRef::ClusterResource { resource } = &self.subject {
            resource.validate().map_err(invalid)?;
        }
        if self.authority.connections.len() > MAX_CONNECTIONS
            || self
                .authority
                .connections
                .iter()
                .collect::<BTreeSet<_>>()
                .len()
                != self.authority.connections.len()
        {
            return Err(invalid("name each connection once, sixteen at most"));
        }
        if self
            .authority
            .responsibility
            .as_ref()
            .is_some_and(|r| r.version == 0)
        {
            return Err(invalid("a responsibility's version starts at 1"));
        }
        if let SourceRef::Cadence { responsibility, .. } = &self.source {
            if self.authority.responsibility.as_ref().map(|r| r.id) != Some(*responsibility) {
                return Err(invalid(
                    "work from a responsibility's cadence is held to that responsibility",
                ));
            }
        }

        // Evidence: named once each, by a stable name.
        if self.evidence.is_empty() || self.evidence.len() > MAX_EVIDENCE {
            return Err(invalid(
                "require between one and sixteen pieces of evidence",
            ));
        }
        let mut ids = BTreeSet::new();
        for requirement in &self.evidence {
            slug(&requirement.id, 64, "an evidence id").map_err(invalid)?;
            if !ids.insert(requirement.id.as_str()) {
                return Err(invalid("name each piece of evidence once"));
            }
        }
        let requires = |evaluator: Evaluator| self.requires(evaluator);

        // Actions: named once each, as a connector capability.
        if self.actions.len() > MAX_ACTIONS {
            return Err(invalid("permit thirty-two actions at most"));
        }
        let mut capabilities = BTreeSet::new();
        for action in &self.actions {
            capability(&action.capability).map_err(invalid)?;
            if !capabilities.insert(action.capability.as_str()) {
                return Err(invalid("name each action once"));
            }
        }
        let changes = |action: &ActionSpec| action.effect != CapabilityEffect::Read;
        // An effect outside ORBIT is not proven by the record of having sent it.
        if self.actions.iter().any(changes)
            && !self.evidence.iter().any(|r| r.evaluator.reads_back())
        {
            return Err(invalid(
                "work that may change something requires evidence read back from the subject",
            ));
        }
        if self.actions.iter().any(|a| a.approval_required)
            && !requires(Evaluator::ApprovalRecorded)
        {
            return Err(invalid(
                "an action that needs approval requires the recorded approval as evidence",
            ));
        }

        match &self.goal {
            GoalSpec::Report {
                title,
                sections,
                window_hours,
            } => {
                text(title, 200, "the report's title").map_err(invalid)?;
                if sections.is_empty() || sections.len() > 20 {
                    return Err(invalid("a report has between one and twenty sections"));
                }
                for section in sections {
                    text(section, 200, "a section's title").map_err(invalid)?;
                }
                if !(1..=8760).contains(window_hours) {
                    return Err(invalid("a report covers between one hour and one year"));
                }
                if self.actions.iter().any(changes) {
                    return Err(invalid("a report changes nothing"));
                }
                if !requires(Evaluator::ArtifactStored) && !requires(Evaluator::OutputDelivered) {
                    return Err(invalid(
                        "a report requires its stored artifact or its delivery as evidence",
                    ));
                }
            }
            GoalSpec::HealthInvestigation {
                question,
                max_findings,
            } => {
                text(question, 2000, "the question").map_err(invalid)?;
                if !(1..=50).contains(max_findings) {
                    return Err(invalid(
                        "an investigation reports between one and fifty findings",
                    ));
                }
                if matches!(self.subject, SubjectRef::None {}) {
                    return Err(invalid("an investigation is about a subject"));
                }
                if self.actions.iter().any(changes) {
                    return Err(invalid("an investigation changes nothing"));
                }
                // Effect is supplied by the contract author. Only known reads
                // can be requested for an investigation of a Deployment.
                if matches!(&self.subject, SubjectRef::ClusterResource { resource }
                    if resource.group == "apps" && resource.kind == "Deployment")
                    && self.actions.iter().any(|action| {
                        !matches!(
                            action.capability.as_str(),
                            "kubernetes.deployments.get"
                                | "kubernetes.deployments.inventory"
                                | "kubernetes.workloads.inventory"
                                | "kubernetes.pods.revision_signals"
                                | "kubernetes.pods.list"
                                | "kubernetes.replicasets.list"
                                | "kubernetes.pods.get"
                                | "kubernetes.pods.logs"
                                | "kubernetes.events.list"
                        )
                    })
                {
                    return Err(invalid(
                        "a Deployment investigation permits only diagnostic reads",
                    ));
                }
                if !requires(Evaluator::ResourceRead) {
                    return Err(invalid(
                        "an investigation requires the platform's own read of the subject",
                    ));
                }
            }
            GoalSpec::ApprovedRecovery { action, limits } => {
                if matches!(self.subject, SubjectRef::None {}) {
                    return Err(invalid("a recovery is about a subject"));
                }
                let permitted = self
                    .actions
                    .iter()
                    .find(|a| &a.capability == action)
                    .ok_or(invalid(
                        "the recovery's action is not among the permitted actions",
                    ))?;
                if !changes(permitted) || !permitted.approval_required {
                    return Err(invalid(
                        "the recovery's action changes the subject and needs approval",
                    ));
                }
                // The other actions of a recovery only look.
                if self
                    .actions
                    .iter()
                    .any(|a| changes(a) && &a.capability != action)
                {
                    return Err(invalid(
                        "a recovery permits one action that changes something",
                    ));
                }
                if limits.len() > 16 {
                    return Err(invalid("a recovery has sixteen limits at most"));
                }
                for key in limits.keys() {
                    slug(key, 64, "a limit's name").map_err(invalid)?;
                }
                for needed in [
                    Evaluator::ApprovalRecorded,
                    Evaluator::EffectReceipt,
                    Evaluator::ResourceRead,
                ] {
                    if !requires(needed) {
                        return Err(invalid(
                            "a recovery requires its approval, the broker's receipt and a read of the subject afterwards",
                        ));
                    }
                }
            }
            GoalSpec::Code { goal } => {
                let SubjectRef::CodeHostItem { .. } = &self.subject else {
                    return Err(invalid("a code goal is about an issue on a code host"));
                };
                if self.evidence.len() != 1 || !requires(Evaluator::CodeDelivery) {
                    return Err(invalid(
                        "a code goal is decided by the delivery evaluator alone",
                    ));
                }
                let writes = matches!(goal, Goal::TestedChange { .. });
                if !writes && self.actions.iter().any(changes) {
                    return Err(invalid(
                        "a read-only goal permits no action that changes something",
                    ));
                }
            }
        }
        if serde_json::to_vec(self).map_or(usize::MAX, |bytes| bytes.len()) > MAX_CONTRACT_BYTES {
            return Err(invalid("a work contract is at most 16 KiB"));
        }
        Ok(())
    }

    /// What the work is about, for whom. It does not cover who acts, with which
    /// credential, what started it or which attempt this is, and it does not cover
    /// how the subject is addressed: as in `DeliveryBinding::resource_digest`, a
    /// rename does not change it.
    pub fn resource_digest(&self) -> String {
        self.subject.resource_digest(self.tenant)
    }

    /// The work: the resource and what is expected of it. Two attempts at the same
    /// work have the same digest.
    pub fn work_digest(&self) -> String {
        canonical_checksum(&(
            self.tenant,
            self.subject.identity(),
            &self.goal,
            &self.evidence,
        ))
    }

    pub fn authority_digest(&self) -> String {
        canonical_checksum(&self.authority)
    }

    /// Everything, including the attempt. What evidence of this attempt carries.
    pub fn attempt_digest(&self) -> String {
        canonical_checksum(self)
    }

    /// The code goal and its issue, when this is code-host work.
    pub fn code(&self) -> Option<(&WorkItemRef, &Goal)> {
        match (&self.subject, &self.goal) {
            (SubjectRef::CodeHostItem { item }, GoalSpec::Code { goal }) => Some((item, goal)),
            _ => None,
        }
    }

    /// A version 2 delivery binding, read as a work contract. The binding stays the
    /// record the run is held to; this is a view of it.
    pub fn of_binding(
        binding: &DeliveryBinding,
        source: SourceRef,
        owner: Uuid,
        actor: Actor,
    ) -> Result<Self, Refusal> {
        Self::of_code(
            binding.work.clone(),
            binding.goal.clone(),
            binding.attempt,
            binding.connection_id,
            source,
            owner,
            actor,
        )
    }

    /// A version 1 snapshot, read as a work contract. Its repository is named by
    /// path, as version 1 stored it; nothing is resolved here.
    pub fn of_v1(
        v1: &V1Binding,
        attempt: Uuid,
        source: SourceRef,
        owner: Uuid,
        actor: Actor,
    ) -> Result<Self, Refusal> {
        Self::of_code(
            v1.work.clone(),
            v1.goal.clone(),
            attempt,
            v1.connection_id,
            source,
            owner,
            actor,
        )
    }

    fn of_code(
        item: WorkItemRef,
        goal: Goal,
        attempt: Uuid,
        connection: Uuid,
        source: SourceRef,
        owner: Uuid,
        actor: Actor,
    ) -> Result<Self, Refusal> {
        let actions = match &goal {
            Goal::ReadOnly {} => Vec::new(),
            // The two writes of a tested change, by the names and effects the
            // connector's manifest gives them (`builtin_manifests`; an API test
            // compares them).
            Goal::TestedChange { .. } => {
                use orbit_domain::work::CodeHostKind;
                use CapabilityEffect::{ExternalSideEffect, Write};
                let host = item.repository.instance.kind;
                let propose = match host {
                    CodeHostKind::Github => ("pulls.create", Write),
                    CodeHostKind::Gitlab => ("merge_requests.create", ExternalSideEffect),
                };
                [("repo.push", ExternalSideEffect), propose]
                    .into_iter()
                    .map(|(capability, effect)| ActionSpec {
                        capability: format!("{}.{capability}", host.as_str()),
                        effect,
                        approval_required: false,
                    })
                    .collect()
            }
        };
        let contract = Self {
            version: WORK_CONTRACT_VERSION,
            tenant: item.tenant,
            source,
            subject: SubjectRef::CodeHostItem { item },
            goal: GoalSpec::Code { goal },
            evidence: vec![EvidenceRequirement {
                id: "delivery".into(),
                evaluator: Evaluator::CodeDelivery,
            }],
            actions,
            authority: Authority {
                tenant: Uuid::nil(),
                owner,
                actor,
                responsibility: None,
                connections: vec![connection],
            },
            attempt,
        };
        let contract = Self {
            authority: Authority {
                tenant: contract.tenant,
                ..contract.authority
            },
            ..contract
        };
        contract.validate()?;
        Ok(contract)
    }
}

pub(crate) fn bounded(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect()
}

/// Text a person wrote: not empty, bounded, no control characters.
fn text(value: &str, max: usize, what: &'static str) -> Result<(), &'static str> {
    if value.trim().is_empty() || value.chars().count() > max || value.chars().any(char::is_control)
    {
        return Err(what_is_bounded(what));
    }
    Ok(())
}

fn name(value: &str, max: usize, what: &'static str) -> Result<(), &'static str> {
    if value.is_empty()
        || value.len() > max
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(what_is_bounded(what));
    }
    Ok(())
}

fn slug(value: &str, max: usize, what: &'static str) -> Result<(), &'static str> {
    if value.is_empty()
        || value.len() > max
        || !value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-.:".contains(&b))
    {
        return Err(what_is_bounded(what));
    }
    Ok(())
}

/// `connector.capability[.more]`: lowercase segments joined by dots, as manifests name them.
fn capability(value: &str) -> Result<(), &'static str> {
    let segments: Vec<&str> = value.split('.').collect();
    if value.len() > 120
        || segments.len() < 2
        || segments.iter().any(|s| {
            s.is_empty()
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
    {
        return Err("name an action as connector.capability");
    }
    Ok(())
}

fn what_is_bounded(what: &'static str) -> &'static str {
    match what {
        "the report's title" => "the report's title is one to 200 characters",
        "a section's title" => "a section's title is one to 200 characters",
        "the question" => "the question is one to 2000 characters",
        "the queue item's key" => "the queue item's key is one to 300 characters without spaces",
        "the occurrence key" => "the occurrence key is one to 300 characters without spaces",
        "an evidence id" => "an evidence id is a lowercase name of at most 64 characters",
        "a limit's name" => "a limit's name is a lowercase name of at most 64 characters",
        _ => "a name in the work contract is out of bounds",
    }
}
