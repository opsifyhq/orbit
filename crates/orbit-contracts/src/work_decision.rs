//! Whether one attempt met its work contract, decided from records and kept
//! (#741, ADR 0028).
//!
//! Three things are kept apart: how the run ended (the execution or team run), what
//! the source was told (issue sync, a queue's labels), and whether the goal was met.
//! Only the last is decided here, and only from [`Fact`]s: records the control plane
//! or the broker made itself. Nothing in a fact is something the agent said.
//!
//! [`decide`] is a function of its arguments. The same contract, binding, facts and
//! clock give the same [`Decision`], field for field, on any replica and after any
//! restart. A final decision is stored once with the facts it read, and is read back
//! afterwards instead of being made again.
//!
//! This build has the code for three evaluators: `output_delivered.v1`,
//! `artifact_stored.v1` and, for an investigation, `resource_read.v1`. A requirement that names another is recorded as
//! [`EvidenceState::Unsupported`]: it is not guessed, and it does not complete
//! anything. Code for an evaluator does not make its work run: that is
//! [`Support::of_this_build`](crate::work_contract::Support::of_this_build).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_domain::work::Sameness;

use crate::artifact::ArtifactKind;
use crate::work_contract::{Authority, Evaluator, GoalSpec, SubjectRef, WorkContract};

pub const VERSION: u8 = 1;

/// The run that is the attempt: one agent's execution, or a team's run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RunRef {
    Execution { id: Uuid },
    TeamRun { id: Uuid },
}

/// What a decision, and every fact it accepts, is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bound {
    pub tenant: Uuid,
    /// The piece of work in the ledger.
    pub work: Uuid,
    /// The attempt the contract names (`WorkContract::attempt`).
    pub attempt: Uuid,
    pub run: RunRef,
    /// Evidence counts from here: the moment the attempt's run was written.
    pub from: DateTime<Utc>,
    /// Until here evidence that is not there yet may still come, and a decision that
    /// would rest on its absence is not made.
    pub quiet_until: DateTime<Utc>,
}

/// Where a delivery of a run's output stands, as the delivery loop recorded it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    Pending,
    Sending,
    Succeeded,
    Failed,
    Dead,
    /// The delivery loop decided not to send it.
    Skipped,
}

impl DeliveryStatus {
    pub fn parse(value: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(value.to_owned())).ok()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Sending => "sending",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Dead => "dead",
            Self::Skipped => "skipped",
        }
    }
}

/// How a stored artifact was found when the decision read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactCondition {
    /// Not revoked, and its stored bytes have its digest.
    Intact,
    /// A person took it back. Its content is gone.
    Revoked,
    /// Not revoked, and its content is missing or does not have its digest.
    Damaged,
}

/// What the other side answered when the control plane asked for the subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReadAnswer {
    /// There is an object at that place. `observed` is the object that answered, with
    /// the ids it has, never a copy of what was asked for: one that was deleted and
    /// created again has another id.
    Found {
        observed: Box<SubjectRef>,
        /// The other side's own name for the state that was read, as it gave it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
    },
    /// The other side answered that there is nothing at that place.
    Absent,
    /// The other side answered and did not let the control plane read.
    Refused,
    /// No usable answer: no connection, a time-out, an error of the other side.
    Unanswered,
}

/// What a fact found. One variant for each evaluator this build has the code for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Finding {
    /// One delivery of the run's output. The receiver's address and what was sent are
    /// not part of it: an output's address is a secret.
    Delivery {
        delivery: Uuid,
        output: Uuid,
        status: DeliveryStatus,
        #[serde(
            default,
            rename = "responseStatus",
            skip_serializing_if = "Option::is_none"
        )]
        response_status: Option<i32>,
    },
    /// One artifact the run stored (ADR 0029). Its content is not part of it.
    Artifact {
        artifact: Uuid,
        name: String,
        #[serde(rename = "artifactKind")]
        artifact_kind: ArtifactKind,
        version: u16,
        digest: String,
        size: i32,
        condition: ArtifactCondition,
    },
    /// One request of the control plane for the subject, made by itself and not by the
    /// run. The fact's own subject is what was asked for. What the object said about
    /// its health is not part of it.
    Read { read: Uuid, answer: ReadAnswer },
}

impl Finding {
    /// The evaluator that reads this kind of finding.
    pub fn evaluator(&self) -> Evaluator {
        match self {
            Self::Delivery { .. } => Evaluator::OutputDelivered,
            Self::Artifact { .. } => Evaluator::ArtifactStored,
            Self::Read { .. } => Evaluator::ResourceRead,
        }
    }

    /// A short name for the record behind the finding.
    pub fn reference(&self) -> String {
        match self {
            Self::Delivery { delivery, .. } => format!("output_delivery:{delivery}"),
            Self::Artifact { artifact, .. } => format!("artifact:{artifact}"),
            Self::Read { read, .. } => format!("resource_read:{read}"),
        }
    }
}

/// One record offered as evidence, with what it says it is about. A fact is accepted
/// only when all of that equals the decision's [`Bound`] and the contract's subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fact {
    pub tenant: Uuid,
    pub work: Uuid,
    pub attempt: Uuid,
    pub run: RunRef,
    pub subject: SubjectRef,
    /// When the record was last written.
    pub observed_at: DateTime<Utc>,
    pub finding: Finding,
}

/// Where one requirement stands. Everything but `satisfied` stays visible as what it
/// is; none of them is folded into a plain "failed".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceState {
    Satisfied,
    /// There is no evidence, or not enough of it.
    Insufficient,
    /// The only evidence is from before the attempt.
    Expired,
    /// Part of what was required is shown and part is not.
    Partial,
    /// The outside system, or a person, refused.
    Denied,
    /// The records disagree, or a result is not known.
    Uncertain,
    /// This build has no code for the evaluator.
    Unsupported,
}

impl EvidenceState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Satisfied => "satisfied",
            Self::Insufficient => "insufficient",
            Self::Expired => "expired",
            Self::Partial => "partial",
            Self::Denied => "denied",
            Self::Uncertain => "uncertain",
            Self::Unsupported => "unsupported",
        }
    }
}

/// One requirement of the contract and what decided it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequirementDecision {
    /// The requirement's name in the contract.
    pub id: String,
    pub evaluator: Evaluator,
    pub state: EvidenceState,
    /// The records compared, in words. Never agent output.
    pub reason: String,
    /// The facts the state rests on ([`Finding::reference`]).
    pub evidence: Vec<String>,
}

/// A fact that was offered and not accepted, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rejected {
    pub reference: String,
    pub reason: String,
}

/// Whether the goal was met.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Every requirement is satisfied.
    Completed,
    /// At least one requirement is known not to be satisfied.
    NotCompleted,
    /// No requirement is known to have failed, and at least one is not known.
    Uncertain,
    /// A requirement names an evaluator this build has no code for.
    Unsupported,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::NotCompleted => "not_completed",
            Self::Uncertain => "uncertain",
            Self::Unsupported => "unsupported",
        }
    }
}

/// The decision for one attempt, with everything it was made from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Decision {
    pub version: u8,
    pub bound: Bound,
    /// Who the work was done for and by, as the contract froze it.
    pub authority: Authority,
    pub subject: SubjectRef,
    /// The contract's goal kind.
    pub goal: String,
    pub outcome: Outcome,
    /// One sentence for the work's history.
    pub reason: String,
    /// One entry for each requirement of the contract, in the contract's order.
    pub requirements: Vec<RequirementDecision>,
    /// The facts that were accepted, in the order they were read. Deciding again from
    /// these gives this decision.
    pub facts: Vec<Fact>,
    pub rejected: Vec<Rejected>,
    /// The clock the decision was made with.
    pub decided_at: DateTime<Utc>,
}

/// What [`decide`] says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Evidence may still come. Nothing is stored; ask again later.
    Pending(String),
    Final(Box<Decision>),
}

/// A stable UID can survive an endpoint change. It cannot authorize
/// evidence collected from a different Kubernetes resource path.
fn evidence_subject(actual: &SubjectRef, expected: &SubjectRef) -> Sameness {
    if let (
        SubjectRef::ClusterResource { resource: a },
        SubjectRef::ClusterResource { resource: b },
    ) = (actual, expected)
    {
        if a.namespace != b.namespace || a.group != b.group || a.kind != b.kind || a.name != b.name
        {
            return Sameness::Different;
        }
    }
    actual.same(expected)
}

/// Why `fact` is not about what `bound` and `subject` name, when it is not.
fn misbound(
    fact: &Fact,
    bound: &Bound,
    subject: &SubjectRef,
    now: DateTime<Utc>,
) -> Option<&'static str> {
    if fact.tenant != bound.tenant {
        return Some("it belongs to another organization");
    }
    if fact.work != bound.work {
        return Some("it belongs to another piece of work");
    }
    if fact.attempt != bound.attempt {
        return Some("it belongs to another attempt");
    }
    if fact.run != bound.run {
        return Some("it belongs to another run");
    }
    match evidence_subject(&fact.subject, subject) {
        Sameness::Same => {}
        Sameness::Different => return Some("it is about another subject"),
        Sameness::Unknown => {
            return Some("whether it is about the same subject cannot be established")
        }
    }
    if fact.observed_at > now {
        return Some("it is dated after the decision");
    }
    None
}

enum Read {
    Pending(String),
    Done(EvidenceState, String, Vec<String>),
}

/// `output_delivered.v1`: an output was delivered and the receiver's answer is held.
/// It reads the delivery loop's own records and does not judge what was delivered.
fn output_delivered(facts: &[&Fact], bound: &Bound, now: DateTime<Utc>) -> Read {
    let deliveries: Vec<(&Fact, DeliveryStatus)> = facts
        .iter()
        .filter_map(|fact| match &fact.finding {
            Finding::Delivery { status, .. } => Some((*fact, *status)),
            _ => None,
        })
        .collect();
    let current: Vec<&(&Fact, DeliveryStatus)> = deliveries
        .iter()
        .filter(|(fact, _)| fact.observed_at >= bound.from)
        .collect();
    let references = |of: &[&(&Fact, DeliveryStatus)]| {
        of.iter()
            .map(|(fact, _)| fact.finding.reference())
            .collect()
    };
    if current.is_empty() {
        if !deliveries.is_empty() {
            let all: Vec<&(&Fact, DeliveryStatus)> = deliveries.iter().collect();
            return Read::Done(
                EvidenceState::Expired,
                "the only delivery records are from before the attempt".into(),
                references(&all),
            );
        }
        if now < bound.quiet_until {
            return Read::Pending("no delivery is recorded yet".into());
        }
        return Read::Done(
            EvidenceState::Insufficient,
            "the report was written and no enabled output delivered it".into(),
            Vec::new(),
        );
    }
    if current
        .iter()
        .any(|(_, status)| matches!(status, DeliveryStatus::Pending | DeliveryStatus::Sending))
    {
        return Read::Pending("a delivery is still being made".into());
    }
    let succeeded: Vec<&(&Fact, DeliveryStatus)> = current
        .iter()
        .copied()
        .filter(|(_, status)| *status == DeliveryStatus::Succeeded)
        .collect();
    if !succeeded.is_empty() {
        return Read::Done(
            EvidenceState::Satisfied,
            "output_delivered.v1: an output was delivered and its receiver answered".into(),
            references(&succeeded),
        );
    }
    let statuses = current
        .iter()
        .map(|(_, status)| status.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    // A receiver that answered and refused is a refusal. A delivery that ended with
    // no answer may or may not have arrived: that is not known. A delivery nobody
    // sent is no evidence.
    let ended = |fact: &Fact| match &fact.finding {
        Finding::Delivery {
            status: DeliveryStatus::Failed | DeliveryStatus::Dead,
            response_status,
            ..
        } => Some(response_status.is_some()),
        _ => None,
    };
    let answers: Vec<bool> = current.iter().filter_map(|(fact, _)| ended(fact)).collect();
    Read::Done(
        if answers.contains(&true) {
            EvidenceState::Denied
        } else if answers.contains(&false) {
            EvidenceState::Uncertain
        } else {
            EvidenceState::Insufficient
        },
        format!("the report was written and its delivery did not succeed ({statuses})"),
        references(&current),
    )
}

/// The kind of artifact that shows `goal` was met, where one does.
pub fn evidence_artifact(goal: &GoalSpec) -> Option<ArtifactKind> {
    match goal {
        GoalSpec::Report { .. } => Some(ArtifactKind::Report),
        GoalSpec::HealthInvestigation { .. } => Some(ArtifactKind::FindingSet),
        _ => None,
    }
}

/// `artifact_stored.v1`: the run stored the artifact the requirement names, and it
/// is still there as it was stored. The artifact has the requirement's id as its
/// name and the kind the goal asks for. What it says is not judged.
///
/// It never waits: only a running execution stores, so what is not there when the
/// run has ended does not come.
fn artifact_stored(facts: &[&Fact], required: &str, goal: &GoalSpec, bound: &Bound) -> Read {
    let Some(kind) = evidence_artifact(goal) else {
        return Read::Done(
            EvidenceState::Unsupported,
            format!(
                "this build has no code for artifact_stored.v1 on a goal of kind {}",
                goal.kind()
            ),
            Vec::new(),
        );
    };
    let named: Vec<(&Fact, ArtifactCondition)> = facts
        .iter()
        .filter_map(|fact| match &fact.finding {
            Finding::Artifact {
                name,
                artifact_kind,
                condition,
                ..
            } if name == required && *artifact_kind == kind => Some((*fact, *condition)),
            _ => None,
        })
        .collect();
    let current: Vec<(&Fact, ArtifactCondition)> = named
        .iter()
        .copied()
        .filter(|(fact, _)| fact.observed_at >= bound.from)
        .collect();
    let with = |of: &[(&Fact, ArtifactCondition)], condition: Option<ArtifactCondition>| {
        of.iter()
            .filter(|(_, is)| condition.is_none_or(|wanted| *is == wanted))
            .map(|(fact, _)| fact.finding.reference())
            .collect::<Vec<_>>()
    };
    let kind = kind.as_str();
    if current.is_empty() {
        return if named.is_empty() {
            Read::Done(
                EvidenceState::Insufficient,
                format!("the run ended and stored no {kind} named '{required}'"),
                Vec::new(),
            )
        } else {
            Read::Done(
                EvidenceState::Expired,
                format!("the only {kind} named '{required}' is from before the attempt"),
                with(&named, None),
            )
        };
    }
    for (condition, state, reason) in [
        (
            ArtifactCondition::Intact,
            EvidenceState::Satisfied,
            format!("artifact_stored.v1: the run stored the {kind} '{required}'"),
        ),
        (
            ArtifactCondition::Damaged,
            EvidenceState::Uncertain,
            format!("the {kind} '{required}' was stored and its content is not what was stored"),
        ),
    ] {
        let found = with(&current, Some(condition));
        if !found.is_empty() {
            return Read::Done(state, reason, found);
        }
    }
    Read::Done(
        EvidenceState::Denied,
        format!("the {kind} '{required}' was stored and then revoked"),
        with(&current, Some(ArtifactCondition::Revoked)),
    )
}

/// `resource_read.v1` for an investigation: the control plane asked for the subject
/// itself during the attempt, and the object that answered is the subject. It shows
/// that the investigation was about something that was there. It judges neither the
/// object's health nor what the agent found.
///
/// Only an investigation is decided. After a change, a read counts only when it comes
/// after the change, and this evaluator is given no record of one.
fn resource_read(
    facts: &[&Fact],
    subject: &SubjectRef,
    goal: &GoalSpec,
    bound: &Bound,
    now: DateTime<Utc>,
) -> Read {
    if !matches!(goal, GoalSpec::HealthInvestigation { .. }) {
        return Read::Done(
            EvidenceState::Unsupported,
            format!(
                "this build has no code for resource_read.v1 on a goal of kind {}",
                goal.kind()
            ),
            Vec::new(),
        );
    }
    // A subject known only by its place is not known to be the same as itself.
    if subject.same(subject) != Sameness::Same {
        return Read::Done(
            EvidenceState::Uncertain,
            "the contract names its subject by place only: whether what is there is the \
             subject cannot be established"
                .into(),
            Vec::new(),
        );
    }
    let reads: Vec<(&Fact, &ReadAnswer)> = facts
        .iter()
        .filter_map(|fact| match &fact.finding {
            Finding::Read { answer, .. } => Some((*fact, answer)),
            _ => None,
        })
        .collect();
    let of = |wanted: &dyn Fn(&ReadAnswer) -> bool| {
        reads
            .iter()
            .filter(|(fact, answer)| fact.observed_at >= bound.from && wanted(answer))
            .map(|(fact, _)| fact.finding.reference())
            .collect::<Vec<_>>()
    };
    let found = |sameness: Sameness| {
        of(
            &|answer| matches!(answer, ReadAnswer::Found { observed, .. } if evidence_subject(observed,subject) == sameness),
        )
    };
    let is = |kind: ReadAnswer| of(&|answer| *answer == kind);

    let (same, other) = (found(Sameness::Same), found(Sameness::Different));
    let (absent, unknown) = (is(ReadAnswer::Absent), found(Sameness::Unknown));
    let gone: Vec<String> = absent.iter().chain(&other).cloned().collect();
    if !same.is_empty() && !gone.is_empty() {
        return Read::Done(
            EvidenceState::Uncertain,
            "the reads disagree: the subject was there in one and not in another".into(),
            same.into_iter().chain(gone).collect(),
        );
    }
    if !same.is_empty() {
        return Read::Done(
            EvidenceState::Satisfied,
            "resource_read.v1: the control plane read the subject during the attempt".into(),
            same,
        );
    }
    if !gone.is_empty() {
        return Read::Done(
            EvidenceState::Insufficient,
            if other.is_empty() {
                "the subject was not there when the control plane read it"
            } else {
                "another object was at the subject's place when the control plane read it"
            }
            .into(),
            gone,
        );
    }
    if !unknown.is_empty() {
        return Read::Done(
            EvidenceState::Uncertain,
            "an object was read and whether it is the subject cannot be established".into(),
            unknown,
        );
    }
    // Nothing read says anything about the subject yet, and the control plane may ask
    // again.
    if now < bound.quiet_until {
        return Read::Pending("the control plane has not read the subject yet".into());
    }
    let (refused, unanswered) = (is(ReadAnswer::Refused), is(ReadAnswer::Unanswered));
    if !refused.is_empty() {
        return Read::Done(
            EvidenceState::Denied,
            "the control plane asked for the subject and was refused".into(),
            refused,
        );
    }
    if !unanswered.is_empty() {
        return Read::Done(
            EvidenceState::Uncertain,
            "the control plane asked for the subject and got no usable answer".into(),
            unanswered,
        );
    }
    if !reads.is_empty() {
        return Read::Done(
            EvidenceState::Expired,
            "the only reads of the subject are from before the attempt".into(),
            reads
                .iter()
                .map(|(fact, _)| fact.finding.reference())
                .collect(),
        );
    }
    Read::Done(
        EvidenceState::Insufficient,
        "the control plane did not read the subject".into(),
        Vec::new(),
    )
}

/// Decide whether the attempt `bound` names met `contract`, from `facts`, at `now`.
///
/// A fact that is not bound to exactly this tenant, work, attempt, run and subject is
/// set aside with the reason and decides nothing. The run's own status and the
/// agent's answer are not arguments: a run that says it delivered, with no delivery
/// record, has delivered nothing.
pub fn decide(
    contract: &WorkContract,
    bound: &Bound,
    facts: &[Fact],
    now: DateTime<Utc>,
) -> Verdict {
    let mut accepted: Vec<&Fact> = Vec::new();
    let mut rejected = Vec::new();
    for fact in facts {
        match misbound(fact, bound, &contract.subject, now) {
            Some(reason) => rejected.push(Rejected {
                reference: fact.finding.reference(),
                reason: reason.to_owned(),
            }),
            None => accepted.push(fact),
        }
    }
    let mut requirements = Vec::with_capacity(contract.evidence.len());
    for requirement in &contract.evidence {
        let own: Vec<&Fact> = accepted
            .iter()
            .copied()
            .filter(|fact| fact.finding.evaluator() == requirement.evaluator)
            .collect();
        let read = match requirement.evaluator {
            Evaluator::OutputDelivered => output_delivered(&own, bound, now),
            Evaluator::ArtifactStored => {
                artifact_stored(&own, &requirement.id, &contract.goal, bound)
            }
            Evaluator::ResourceRead => {
                resource_read(&own, &contract.subject, &contract.goal, bound, now)
            }
            other => Read::Done(
                EvidenceState::Unsupported,
                format!("this build has no code for {}", other.as_str()),
                Vec::new(),
            ),
        };
        match read {
            Read::Pending(why) => return Verdict::Pending(why),
            Read::Done(state, reason, evidence) => requirements.push(RequirementDecision {
                id: requirement.id.clone(),
                evaluator: requirement.evaluator,
                state,
                reason,
                evidence,
            }),
        }
    }
    let has = |state: EvidenceState| requirements.iter().any(|r| r.state == state);
    let outcome = if requirements.is_empty() {
        // A contract with nothing to show is not completed by showing nothing.
        Outcome::Unsupported
    } else if requirements
        .iter()
        .all(|r| r.state == EvidenceState::Satisfied)
    {
        Outcome::Completed
    } else if has(EvidenceState::Unsupported) {
        Outcome::Unsupported
    } else if has(EvidenceState::Insufficient)
        || has(EvidenceState::Expired)
        || has(EvidenceState::Partial)
        || has(EvidenceState::Denied)
    {
        Outcome::NotCompleted
    } else {
        Outcome::Uncertain
    };
    // The first requirement that is not satisfied says why; a completed decision is
    // explained by its last requirement.
    let reason = requirements
        .iter()
        .find(|r| r.state != EvidenceState::Satisfied)
        .or(requirements.last())
        .map(|r| r.reason.clone())
        .unwrap_or_else(|| "the contract requires no evidence".into());
    Verdict::Final(Box::new(Decision {
        version: VERSION,
        bound: bound.clone(),
        authority: contract.authority.clone(),
        subject: contract.subject.clone(),
        goal: contract.goal.kind().to_owned(),
        outcome,
        reason,
        requirements,
        facts: accepted.into_iter().cloned().collect(),
        rejected,
        decided_at: now,
    }))
}

impl Decision {
    /// Decide again from what this decision stored, with its own clock. Equal to
    /// `self` for a decision this build made; a stored decision is nevertheless the
    /// one that counts, also when a later build would decide otherwise.
    pub fn replay(&self, contract: &WorkContract) -> Verdict {
        decide(contract, &self.bound, &self.facts, self.decided_at)
    }
}
