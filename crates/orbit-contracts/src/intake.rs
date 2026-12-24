//! Intake: how a change outside ORBIT becomes a durable record (ADR 0024, #568).
//!
//! ADR 0022 decided that observation is not execution and that every way of learning
//! about a change ends in one idempotent admission. This module is the contract of
//! that path, version 1:
//!
//! - a [`SourceDescriptor`]: what one kind of source can and cannot do, declared and
//!   never inferred;
//! - a [`Batch`] of [`Record`]s: what a reader or a receiver hands over;
//! - [`Admitted`]: what admission answers, and which answers are durable;
//! - [`SourceReader`] and [`Admission`]: the two sides, and [`turn`], the only place
//!   where a reader is told that it may acknowledge.
//!
//! "Source" here is where observations come from. It is not the *work source* of a
//! team queue (`WorkSourceDefinition`) and not the `SourceRef` of a work contract,
//! which says what started a piece of work.
//!
//! What the contract promises: **at-least-once intake and idempotent admission**. A
//! record that reached admission is stored once however often it is handed over, and
//! a reader acknowledges the other side only after admission stored it. It promises
//! nothing about effects outside ORBIT: an execution that a record leads to can still
//! write twice, and that is governed by the delivery and work contracts.
//!
//! Records are untrusted input. A payload is data for a later step, never an
//! instruction, and it is size-limited here. A record carries no credential: the
//! reader holds the connection's secret, and nothing in a batch may repeat it.
//!
//! The store implements [`Admission`] on PostgreSQL, and workers reach it through the worker
//! API (#743). [`SourceReader`] has a namespaced Kubernetes implementation. #745 reads
//! Kubernetes, #746 receives webhooks.
//! [`testing`] has a reference admission in memory and the suite an adapter must pass.

use std::borrow::Cow;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub mod testing;

pub const INTAKE_CONTRACT_VERSION: u32 = 1;

/// Records in one batch.
pub const MAX_BATCH_RECORDS: usize = 1000;
/// The serialized payload of one record.
pub const MAX_RECORD_BYTES: usize = 256 * 1024;
/// How deeply a payload may nest. Parsers stop at some depth, and a payload that cannot
/// be read again inside a batch must be refused alone and not with everything else.
pub const MAX_PAYLOAD_DEPTH: usize = 100;
/// The payloads of one batch together.
pub const MAX_BATCH_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_KEY_CHARS: usize = 512;
/// A position is the other side's own token (an EWS `SyncState` is kilobytes).
pub const MAX_POSITION_BYTES: usize = 64 * 1024;
pub const MAX_KIND_CHARS: usize = 64;
/// The bytes of a request that carries one batch, in the form of
/// [`Batch::for_transport`]: the payloads, and room for a thousand keys, revisions and
/// subjects in any script.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
/// How long a reader holds a source without renewing.
pub const INTAKE_LEASE_SECONDS: u64 = 60;
/// Why a reader could not resume, in its own words.
pub const MAX_REASON_CHARS: usize = 2000;

/// How a source learns of a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeMode {
    /// Read everything on a schedule and hand over the picture as it is now.
    ScheduledRead,
    /// Follow changes, and resume after a stop: from a stored position, or because
    /// the other side holds what was not acknowledged.
    ResumableWatch,
    /// The other side sends; nothing is read.
    Push,
}

/// What a record of the source is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    /// The state of a thing that goes on existing: one row per key, replaced by a
    /// later one. A thousand changes of fifty things are fifty rows.
    State,
    /// Something that happened once: one row per key, never replaced. A thousand
    /// records are a thousand rows.
    Event,
}

/// How two states of one key are told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Revisions {
    /// A number the platform can compare. An older state never replaces a newer one,
    /// in whatever order they arrive.
    Ordered,
    /// A token that can only be compared for equality (a Kubernetes
    /// `resourceVersion`, an EWS `ChangeKey`). The platform cannot tell older from
    /// newer, so the order is the order in which one fenced reader hands them over.
    Opaque,
    /// Events have no revisions.
    None,
}

/// What the other side does with something that was not acknowledged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Redelivery {
    /// Read again from the last committed position (a log, a change feed).
    FromPosition,
    /// Handed out again until acknowledged (a queue with manual acknowledgement).
    UntilAcknowledged,
    /// The sender tries again when it gets no success answer.
    SenderRetries,
    /// Nothing comes again.
    Never,
}

/// How the other side is told that a record is safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Acknowledgement {
    /// Commit a position (an offset, a sync token).
    Position,
    /// Acknowledge each record.
    PerRecord,
    /// Answer the request that carried it.
    Response,
    /// Nothing to tell: a read leaves no trace on the other side.
    None,
}

/// What one kind of source declares. Nothing about a source is assumed from its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceDescriptor {
    /// The version of this contract the source was written for.
    pub contract: u32,
    /// Stable slug, for example `kubernetes.watch`.
    pub kind: String,
    pub records: RecordKind,
    pub modes: Vec<IntakeMode>,
    pub revisions: Revisions,
    /// Whether reading can resume from a [`Position`].
    pub positions: bool,
    pub redelivery: Redelivery,
    pub acknowledgement: Acknowledgement,
    /// Whether the source knows that it missed something: a position the other side
    /// can no longer resume from.
    pub detects_loss: bool,
}

/// Why a descriptor is not one of this contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DescriptorError {
    UnsupportedVersion {
        got: u32,
    },
    Malformed(String),
    /// The declared properties contradict each other. `rule` says which rule.
    Inconsistent {
        rule: &'static str,
    },
}

impl std::fmt::Display for DescriptorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedVersion { got } => write!(
                f,
                "intake contract version {got} is not supported (this build: {INTAKE_CONTRACT_VERSION})"
            ),
            Self::Malformed(reason) => write!(f, "malformed source descriptor: {reason}"),
            Self::Inconsistent { rule } => write!(f, "inconsistent source descriptor: {rule}"),
        }
    }
}

fn is_slug(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.chars().count() <= max
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
}

/// What identifies something for good: not empty, bounded, and nothing a database or a
/// log line cannot hold.
fn is_id(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= MAX_KEY_CHARS
        && !value.chars().any(char::is_control)
}

/// Whether a payload may be stored: its size, and how deeply it nests.
fn payload_fits(payload: &Value) -> bool {
    let mut level = vec![payload];
    for _ in 0..=MAX_PAYLOAD_DEPTH {
        level = level
            .into_iter()
            .flat_map(|value| -> Box<dyn Iterator<Item = &Value>> {
                match value {
                    Value::Array(values) => Box::new(values.iter()),
                    Value::Object(values) => Box::new(values.values()),
                    _ => Box::new(std::iter::empty()),
                }
            })
            .collect();
        if level.is_empty() {
            return serde_json::to_vec(payload).is_ok_and(|bytes| bytes.len() <= MAX_RECORD_BYTES);
        }
    }
    false
}

/// `text` cut to one character over `limit`: short, and still over it.
fn cut(text: &mut String, limit: usize) {
    if let Some((end, _)) = text.char_indices().nth(limit + 1) {
        text.truncate(end);
    }
}

impl SourceDescriptor {
    /// Read a descriptor. The version is looked at first, so a descriptor of a later
    /// version is refused as that and not as malformed.
    pub fn parse(value: &Value) -> Result<Self, DescriptorError> {
        match value.get("contract").and_then(Value::as_u64) {
            Some(version) if version == u64::from(INTAKE_CONTRACT_VERSION) => {}
            Some(version) => {
                return Err(DescriptorError::UnsupportedVersion {
                    got: u32::try_from(version).unwrap_or(u32::MAX),
                })
            }
            None => return Err(DescriptorError::Malformed("no contract version".into())),
        }
        let descriptor: Self = serde_json::from_value(value.clone())
            .map_err(|error| DescriptorError::Malformed(error.to_string()))?;
        descriptor.validate()?;
        Ok(descriptor)
    }

    pub fn has(&self, mode: IntakeMode) -> bool {
        self.modes.contains(&mode)
    }

    pub fn validate(&self) -> Result<(), DescriptorError> {
        let inconsistent = |rule| Err(DescriptorError::Inconsistent { rule });
        if self.contract != INTAKE_CONTRACT_VERSION {
            return Err(DescriptorError::UnsupportedVersion { got: self.contract });
        }
        if !is_slug(&self.kind, MAX_KIND_CHARS) {
            return Err(DescriptorError::Malformed(
                "the kind is a slug of lower-case letters, digits, '.', '-' and '_'".into(),
            ));
        }
        if self.modes.is_empty() {
            return inconsistent("a source has at least one mode");
        }
        let mut modes = self.modes.clone();
        modes.sort_by_key(|mode| *mode as u8);
        modes.dedup();
        if modes.len() != self.modes.len() {
            return inconsistent("a mode is listed once");
        }
        match (self.records, self.revisions) {
            (RecordKind::Event, Revisions::None)
            | (RecordKind::State, Revisions::Ordered | Revisions::Opaque) => {}
            (RecordKind::Event, _) => return inconsistent("events have no revisions"),
            (RecordKind::State, Revisions::None) => return inconsistent("a state has revisions"),
        }
        if self.records == RecordKind::Event && self.has(IntakeMode::ScheduledRead) {
            return inconsistent("events cannot be read as a picture of the present");
        }
        // Without a comparable revision the order of two states is the order in
        // which one reader hands them over. Nobody orders what a sender pushes.
        if self.revisions == Revisions::Opaque && self.has(IntakeMode::Push) {
            return inconsistent("pushed states need ordered revisions");
        }
        if self.has(IntakeMode::ResumableWatch)
            && !self.positions
            && self.redelivery != Redelivery::UntilAcknowledged
        {
            return inconsistent(
                "a watch resumes from a position or from what was not acknowledged",
            );
        }
        if self.redelivery == Redelivery::UntilAcknowledged
            && self.acknowledgement != Acknowledgement::PerRecord
        {
            return inconsistent("what is held until acknowledged is acknowledged per record");
        }
        if self.redelivery == Redelivery::FromPosition && !self.positions {
            return inconsistent("redelivery from a position needs positions");
        }
        if self.acknowledgement == Acknowledgement::Position && !self.positions {
            return inconsistent("committing a position needs positions");
        }
        if self.detects_loss && !self.positions {
            return inconsistent("loss is detected by a position that cannot be resumed");
        }
        let push_only = self.modes == [IntakeMode::Push];
        if push_only
            && (self.acknowledgement != Acknowledgement::Response
                || !matches!(
                    self.redelivery,
                    Redelivery::SenderRetries | Redelivery::Never
                ))
        {
            return inconsistent("a pushed record is acknowledged by the answer to its request");
        }
        if !self.has(IntakeMode::Push)
            && (self.acknowledgement == Acknowledgement::Response
                || self.redelivery == Redelivery::SenderRetries)
        {
            return inconsistent("only a push has a sender and a request to answer");
        }
        Ok(())
    }

    /// Whether what happens while nobody receives is gone for good, with no trace and
    /// no read that brings back the present.
    pub fn loses_while_away(&self) -> bool {
        self.redelivery == Redelivery::Never
            && !self.positions
            && !self.has(IntakeMode::ScheduledRead)
    }

    /// Whether a read can repair the picture of the present after a loss: a state
    /// source that can also be read on a schedule. What came and went in between
    /// stays unknown.
    pub fn reconciles(&self) -> bool {
        self.records == RecordKind::State && self.has(IntakeMode::ScheduledRead)
    }
}

/// Where reading can resume. Opaque to the platform: it is stored and handed back,
/// never compared or interpreted. That a position only moves forward is not decided by
/// looking at it but by [`Order::Reader`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Position(pub String);

/// The revision of one state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "order", rename_all = "snake_case")]
pub enum Revision {
    Ordered { value: u64 },
    Opaque { value: String },
}

/// Whether a state that arrives says nothing that the stored one of the same key does
/// not say: it is not stored and changes nothing.
///
/// An older number never replaces a newer one. An equal one says nothing new, unless it
/// brings back a thing that a finished picture found gone: that removal changed no
/// revision. Tokens only say "the same".
pub fn state_is_known(
    (stored, stored_present): (&Revision, bool),
    (new, new_present): (&Revision, bool),
) -> bool {
    match (stored, new) {
        (Revision::Ordered { value: have }, Revision::Ordered { value: new }) => {
            new < have || (new == have && (stored_present || !new_present))
        }
        _ => stored == new && stored_present == new_present,
    }
}

fn present() -> bool {
    true
}

/// One thing a source reports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Record {
    /// The state of `key` at `revision`.
    #[serde(rename_all = "camelCase")]
    State {
        key: String,
        revision: Revision,
        /// False when the thing is gone.
        #[serde(default = "present")]
        present: bool,
        /// Whether this state needs somebody's attention. Decided by the adapter's
        /// fixed rule, not by a model.
        #[serde(default)]
        attention: bool,
        #[serde(default)]
        payload: Value,
    },
    /// Something that happened, identified by `key` for good.
    #[serde(rename_all = "camelCase")]
    Event {
        key: String,
        /// What the event is about, when several events concern one thing (a message
        /// key, a conversation). Never used to drop an event.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<String>,
        #[serde(default)]
        attention: bool,
        #[serde(default)]
        payload: Value,
    },
}

impl Record {
    pub fn key(&self) -> &str {
        match self {
            Self::State { key, .. } | Self::Event { key, .. } => key,
        }
    }

    pub fn kind(&self) -> RecordKind {
        match self {
            Self::State { .. } => RecordKind::State,
            Self::Event { .. } => RecordKind::Event,
        }
    }

    fn payload(&self) -> &Value {
        match self {
            Self::State { payload, .. } | Self::Event { payload, .. } => payload,
        }
    }

    fn payload_mut(&mut self) -> &mut Value {
        match self {
            Self::State { payload, .. } | Self::Event { payload, .. } => payload,
        }
    }

    /// Why this record cannot be stored for a source with `descriptor`, if it cannot.
    pub fn refusal(&self, descriptor: &SourceDescriptor) -> Option<RecordRefusal> {
        let key = self.key();
        if !is_id(key) {
            return Some(RecordRefusal::InvalidKey);
        }
        if self.kind() != descriptor.records {
            return Some(RecordRefusal::WrongKind);
        }
        if let Self::State { revision, .. } = self {
            let matches = matches!(
                (revision, descriptor.revisions),
                (Revision::Ordered { .. }, Revisions::Ordered)
                    | (Revision::Opaque { .. }, Revisions::Opaque)
            );
            if !matches {
                return Some(RecordRefusal::WrongRevision);
            }
        }
        let fits = |text: &str| !text.is_empty() && text.chars().count() <= MAX_KEY_CHARS;
        let bounded = match self {
            Self::State {
                revision: Revision::Opaque { value },
                ..
            } => fits(value),
            Self::Event {
                subject: Some(subject),
                ..
            } => fits(subject),
            _ => true,
        };
        if !bounded {
            return Some(RecordRefusal::TooLong);
        }
        if !payload_fits(self.payload()) {
            return Some(RecordRefusal::PayloadTooLarge);
        }
        None
    }
}

/// What a batch covers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "of", rename_all = "snake_case")]
pub enum Scope {
    /// Changes since the batch before.
    #[default]
    Changes,
    /// Part of a picture of everything that exists now. When the part marked `last`
    /// is admitted, every key of the source that no part of this picture named, and
    /// that nothing else reported while it was drawn, is gone. The id is new for
    /// every attempt: a reader that starts over never reuses the id of a picture it
    /// did not finish.
    Snapshot { id: String, last: bool },
}

/// The reader could not resume: the other side no longer has what came after the
/// stored position. What is true now is read again; what came and went is unknown,
/// and this record says so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Gap {
    /// The position that could not be resumed from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Position>,
    pub reason: String,
}

/// Who orders this batch among the others of its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum Order {
    /// One reader that holds the source's lease. `generation` is the lease's fencing
    /// token. `after` is the sequence number of the checkpoint the reader read from:
    /// admission stores the batch only when that is still the latest one, and then
    /// counts one up. So positions move forward without anybody comparing them.
    Reader { generation: u64, after: u64 },
    /// One delivery of a sender, identified by the sender's own id. Deliveries are
    /// not ordered among each other.
    Delivery { id: String },
}

/// What a reader or a receiver hands to admission.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Batch {
    pub contract: u32,
    /// The organization the source belongs to. Every record of the batch is this
    /// organization's.
    pub tenant: Uuid,
    pub source: Uuid,
    pub order: Order,
    #[serde(default)]
    pub scope: Scope,
    /// Where to resume after this batch. Readers only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<Gap>,
    pub records: Vec<Record>,
    /// Places in `records` whose payload was left out because it is over the limit of a
    /// record. They are rejected as if the payload were there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<usize>,
}

/// Why a whole batch is refused. Nothing of it is stored, and it is not acknowledged:
/// these are faults of the configuration or the reader, and handing the batch over
/// again will not help until somebody fixes them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum BatchRefusal {
    UnsupportedVersion {
        got: u32,
    },
    Malformed(String),
    UnknownSource,
    /// The batch names another organization than the source's.
    WrongTenant,
    TooManyRecords,
    TooLarge,
    /// The batch uses a mode the source did not declare. `rule` says which.
    NotDeclared {
        rule: Cow<'static, str>,
    },
}

impl std::fmt::Display for BatchRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedVersion { got } => write!(
                f,
                "intake contract version {got} is not supported (this build: {INTAKE_CONTRACT_VERSION})"
            ),
            Self::Malformed(reason) => write!(f, "malformed batch: {reason}"),
            Self::UnknownSource => f.write_str("no such source"),
            Self::WrongTenant => f.write_str("the batch names another organization than its source"),
            Self::TooManyRecords => write!(f, "more than {MAX_BATCH_RECORDS} records"),
            Self::TooLarge => write!(f, "the payloads are larger than {MAX_BATCH_BYTES} bytes"),
            Self::NotDeclared { rule } => write!(f, "not declared by the source: {rule}"),
        }
    }
}

/// Why one record of an admitted batch was not stored. The record is kept as a
/// rejection, the rest of the batch is stored, and the batch is acknowledged: one
/// record that can never be stored must not hold up a source for ever.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordRefusal {
    InvalidKey,
    /// A state from a source of events, or the other way round.
    WrongKind,
    /// An ordered revision from a source of opaque ones, or the other way round.
    WrongRevision,
    /// An opaque revision or a subject that is empty or longer than a key may be.
    TooLong,
    /// Larger than a record may be, or nested too deeply.
    PayloadTooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejected {
    /// The record's place in the batch.
    pub index: usize,
    pub refusal: RecordRefusal,
}

impl Batch {
    /// Read a batch. The version is looked at first.
    pub fn parse(value: &Value) -> Result<Self, BatchRefusal> {
        match value.get("contract").and_then(Value::as_u64) {
            Some(version) if version == u64::from(INTAKE_CONTRACT_VERSION) => {}
            Some(version) => {
                return Err(BatchRefusal::UnsupportedVersion {
                    got: u32::try_from(version).unwrap_or(u32::MAX),
                })
            }
            None => return Err(BatchRefusal::Malformed("no contract version".into())),
        }
        // Without a copy of the whole value: a batch may be megabytes.
        Self::deserialize(value).map_err(|error| BatchRefusal::Malformed(error.to_string()))
    }

    /// Why the batch as a whole cannot be admitted for a source with `descriptor`
    /// that belongs to `tenant`, if it cannot. Order and leases are not checked here:
    /// they need the stored state.
    pub fn refusal(&self, tenant: Uuid, descriptor: &SourceDescriptor) -> Option<BatchRefusal> {
        let not_declared =
            |rule: &'static str| Some(BatchRefusal::NotDeclared { rule: rule.into() });
        if self.contract != INTAKE_CONTRACT_VERSION {
            return Some(BatchRefusal::UnsupportedVersion { got: self.contract });
        }
        if self.tenant != tenant {
            return Some(BatchRefusal::WrongTenant);
        }
        if self.records.len() > MAX_BATCH_RECORDS {
            return Some(BatchRefusal::TooManyRecords);
        }
        if self
            .checkpoint
            .as_ref()
            .is_some_and(|position| position.0.len() > MAX_POSITION_BYTES)
        {
            return Some(BatchRefusal::Malformed("the position is too long".into()));
        }
        match &self.order {
            Order::Delivery { id } => {
                if !is_id(id) {
                    return Some(BatchRefusal::Malformed(
                        "the delivery id is empty, too long or has control characters".into(),
                    ));
                }
                if !descriptor.has(IntakeMode::Push) {
                    return not_declared("the source does not receive deliveries");
                }
                if self.checkpoint.is_some() || self.gap.is_some() || self.scope != Scope::Changes {
                    return not_declared("a delivery has no position, gap or snapshot");
                }
            }
            Order::Reader { .. } => {
                if descriptor.modes == [IntakeMode::Push] {
                    return not_declared("the source has no reader");
                }
                if self.checkpoint.is_some() && !descriptor.positions {
                    return not_declared("the source has no positions");
                }
                if self.gap.is_some() && !descriptor.detects_loss {
                    return not_declared("the source does not detect loss");
                }
            }
        }
        if let Some(gap) = &self.gap {
            let position = gap.after.as_ref().map_or(0, |position| position.0.len());
            if gap.reason.chars().count() > MAX_REASON_CHARS || position > MAX_POSITION_BYTES {
                return Some(BatchRefusal::Malformed("the gap is too long".into()));
            }
        }
        if let Scope::Snapshot { id, .. } = &self.scope {
            // Events cannot declare a scheduled read, so this covers them as well.
            if !descriptor.has(IntakeMode::ScheduledRead) {
                return not_declared("the source is not read as a picture of the present");
            }
            if !is_id(id) {
                return Some(BatchRefusal::Malformed(
                    "the snapshot id is empty, too long or has control characters".into(),
                ));
            }
        }
        let mut places = self.omitted.iter().zip(self.omitted.iter().skip(1));
        if !places.all(|(a, b)| a < b)
            || self.omitted.iter().any(|place| {
                self.records
                    .get(*place)
                    .is_none_or(|record| !record.payload().is_null())
            })
        {
            return Some(BatchRefusal::Malformed(
                "the omitted payloads are not places in the batch, in order".into(),
            ));
        }
        // What would be stored. A payload over the record limit is rejected on its
        // own and stores nothing, so it does not count. The bytes of a request are
        // limited by whoever receives it: [`MAX_REQUEST_BYTES`] for the worker API.
        let stored: usize = self
            .records
            .iter()
            .enumerate()
            // A payload that was left out is over the limit, and not the null in its place.
            .filter(|(place, record)| {
                !self.omitted.contains(place) && payload_fits(record.payload())
            })
            .filter_map(|(_, record)| serde_json::to_vec(record.payload()).ok())
            .map(|bytes| bytes.len())
            .sum();
        if stored > MAX_BATCH_BYTES {
            return Some(BatchRefusal::TooLarge);
        }
        None
    }

    /// Why each record cannot be stored for a source with `descriptor`, in their order.
    pub fn record_refusals(&self, descriptor: &SourceDescriptor) -> Vec<Option<RecordRefusal>> {
        self.records
            .iter()
            .enumerate()
            .map(|(place, record)| {
                record.refusal(descriptor).or_else(|| {
                    self.omitted
                        .contains(&place)
                        .then_some(RecordRefusal::PayloadTooLarge)
                })
            })
            .collect()
    }

    /// The same batch in a bounded size, for a request. What admission would refuse
    /// anyway is cut short and refused as before; admission answers both alike. Without
    /// this, one record that is far too large would hold up its source for ever: its
    /// request would never arrive, so it could not be rejected alone.
    pub fn for_transport(mut self) -> Self {
        self.records.truncate(MAX_BATCH_RECORDS + 1);
        match &mut self.order {
            Order::Delivery { id } => cut(id, MAX_KEY_CHARS),
            Order::Reader { .. } => {}
        }
        if let Scope::Snapshot { id, .. } = &mut self.scope {
            cut(id, MAX_KEY_CHARS);
        }
        // Positions are limited in bytes; a character is at least one.
        if let Some(position) = &mut self.checkpoint {
            cut(&mut position.0, MAX_POSITION_BYTES);
        }
        if let Some(gap) = &mut self.gap {
            cut(&mut gap.reason, MAX_REASON_CHARS);
            if let Some(position) = &mut gap.after {
                cut(&mut position.0, MAX_POSITION_BYTES);
            }
        }
        for (place, record) in self.records.iter_mut().enumerate() {
            match record {
                Record::State { key, revision, .. } => {
                    cut(key, MAX_KEY_CHARS);
                    if let Revision::Opaque { value } = revision {
                        cut(value, MAX_KEY_CHARS);
                    }
                }
                Record::Event { key, subject, .. } => {
                    cut(key, MAX_KEY_CHARS);
                    if let Some(subject) = subject {
                        cut(subject, MAX_KEY_CHARS);
                    }
                }
            }
            if !payload_fits(record.payload()) {
                *record.payload_mut() = Value::Null;
                self.omitted.push(place);
            }
        }
        self
    }
}

/// What admission did with a batch that it stored.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stored {
    /// The checkpoint's sequence number after this batch. Readers only.
    pub sequence: Option<u64>,
    /// Records that changed something.
    pub changed: usize,
    /// Records that were known already: a redelivery, an older revision.
    pub unchanged: usize,
    /// Work that this batch opened.
    pub work_opened: usize,
    /// Keys that a finished snapshot found gone.
    pub gone: usize,
    pub rejected: Vec<Rejected>,
}

/// Admission's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Admitted {
    /// Stored, in one transaction with the checkpoint, the delivery id and the work
    /// it opened.
    Stored(Stored),
    /// The same batch was stored before: the same delivery id, or the batch that made
    /// the latest checkpoint handed over again. Nothing changed.
    Duplicate,
    /// The lease is somebody else's by now. Nothing was stored, not even the fact
    /// that this batch was seen: the new holder reads it again.
    Fenced { generation: u64 },
    /// The reader did not read from the latest checkpoint. Nothing was stored. It
    /// reads again from this one.
    Behind {
        sequence: u64,
        position: Option<Position>,
    },
    /// Somebody paused the source. Nothing was stored, and nothing is wrong with the
    /// batch: it is handed over again once the source goes on.
    Paused,
    /// Nothing was stored and handing it over again will not help.
    Refused(BatchRefusal),
}

impl Admitted {
    /// Whether the records of the batch are safe in ORBIT. Only then may the other
    /// side be told so.
    pub fn durable(&self) -> bool {
        matches!(self, Self::Stored(_) | Self::Duplicate)
    }
}

/// What a receiver answers the sender of a delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryAnswer {
    /// Success: do not send it again.
    Accepted,
    /// Not stored for a reason that may pass: send it again.
    Retry,
    /// Not stored and never will be as it is: a client error.
    Rejected,
}

/// The answer to a delivery, from what admission said. `Err` from admission (storage
/// down) is `Retry` as well.
pub fn delivery_answer(admitted: &Admitted) -> DeliveryAnswer {
    match admitted {
        Admitted::Stored(_) | Admitted::Duplicate => DeliveryAnswer::Accepted,
        // A sender that gives up before the source goes on loses the delivery.
        Admitted::Fenced { .. } | Admitted::Behind { .. } | Admitted::Paused => {
            DeliveryAnswer::Retry
        }
        Admitted::Refused(_) => DeliveryAnswer::Rejected,
    }
}

/// A reader's hold on a source. `generation` grows with every takeover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lease {
    pub tenant: Uuid,
    pub source: Uuid,
    pub generation: u64,
}

/// The stored place of a source: how many batches of readers were admitted, and where
/// the last one said to resume.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Checkpoint {
    pub sequence: u64,
    pub position: Option<Position>,
}

/// A reader asks for a source, over the worker API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeaseRequest {
    pub worker_id: String,
}

/// The lease a reader was granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseGrant {
    pub tenant: Uuid,
    pub generation: u64,
    /// The version of the source's configuration it was granted for. Another
    /// configuration ends the lease.
    pub version: u64,
    /// Seconds until it lapses unless renewed.
    pub lease_seconds: u64,
}

/// Extends the grant, and says how reading goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeaseRenewal {
    pub generation: u64,
    /// Since the last renewal a read succeeded and found nothing more to read. This is
    /// what tells a quiet source from one that cannot be reached: both renew.
    #[serde(default)]
    pub caught_up: bool,
}

/// Names the grant to give back or to ask about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeaseRef {
    pub generation: u64,
}

/// Whether the grant still stands. `held: false` tells the reader to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseStatus {
    pub held: bool,
    pub lease_seconds: u64,
}

/// Where a reader goes on. That the lease is gone is said, and never concluded from an
/// answer that has no checkpoint in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "lease", rename_all = "snake_case")]
pub enum Place {
    Held {
        sequence: u64,
        /// Null when there is none. Required, so a reader never starts from the
        /// present because a field was lost.
        #[serde(deserialize_with = "Option::deserialize")]
        position: Option<Position>,
    },
    /// The lease stands and somebody paused the source. The reader reads nothing, so it
    /// takes nothing from the other side that could not be stored.
    Paused,
    Lost,
}

impl Place {
    pub fn held(checkpoint: Checkpoint) -> Self {
        Self::Held {
            sequence: checkpoint.sequence,
            position: checkpoint.position,
        }
    }

    /// Where to resume, when the reader may read.
    pub fn checkpoint(self) -> Option<Checkpoint> {
        match self {
            Self::Held { sequence, position } => Some(Checkpoint { sequence, position }),
            Self::Paused | Self::Lost => None,
        }
    }
}

/// Admission could not answer: storage is down, the request did not arrive. Nothing
/// is known to be stored, so nothing is acknowledged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable(pub String);

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "admission is unavailable: {}", self.0)
    }
}

/// The platform's side. One transaction per batch.
#[async_trait]
pub trait Admission: Send + Sync {
    /// Where a reader with this lease resumes from, if it may read.
    async fn checkpoint(&self, lease: &Lease) -> Result<Place, Unavailable>;
    async fn admit(&self, batch: Batch) -> Result<Admitted, Unavailable>;
}

/// What a read returned.
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    /// Nothing new.
    Idle,
    Records {
        records: Vec<Record>,
        /// Where to resume once these are admitted.
        checkpoint: Option<Position>,
        scope: Scope,
    },
    /// The other side cannot resume from the position it was given. The next read is
    /// asked for the present, from no position.
    Gone { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError(pub String);

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the source could not be read: {}", self.0)
    }
}

/// Proof that a batch is stored. Only [`turn`] makes one, after admission said so, so
/// an adapter cannot acknowledge what admission did not store.
// A private field and not `#[non_exhaustive]`: that would still let any code of
// this crate make one.
#[allow(clippy::manual_non_exhaustive)]
#[derive(Debug)]
pub struct Durable<'a> {
    /// The position the batch asked to resume from.
    pub checkpoint: Option<&'a Position>,
    /// The keys of the batch's records, in order.
    pub keys: &'a [String],
    _made_by_turn: (),
}

/// The other side, for sources that are read. The Kubernetes connector's observation reader
/// implements it.
#[async_trait]
pub trait SourceReader: Send {
    fn descriptor(&self) -> SourceDescriptor;
    /// Read up to `limit` records after `from`. `None` asks for the present. Reading
    /// must not tell the other side that anything is safe.
    async fn read(&mut self, from: Option<&Position>, limit: usize) -> Result<Read, ReadError>;
    /// Tell the other side that these records are safe: commit the position,
    /// acknowledge the messages. Called after admission stored them, and not at all
    /// when it did not. A failure here is not an error of intake: the records come
    /// again and admission knows them.
    async fn acknowledge(&mut self, durable: Durable<'_>) -> Result<(), ReadError>;
}

/// How one turn of a reader ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Turn {
    /// Nothing to read.
    Idle,
    /// A batch was stored and acknowledged.
    Admitted(Stored),
    /// A batch that was stored before was acknowledged.
    Repeated,
    /// The source is paused. Nothing was read, or what was read is not stored and not
    /// acknowledged. The reader keeps its lease and asks again later.
    Paused,
    /// The lease is gone. The reader stops and acknowledges nothing.
    Fenced,
    /// The reader was behind the stored checkpoint. Nothing was stored; the next turn
    /// reads from the stored one.
    Behind,
    Refused(BatchRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnError {
    Read(ReadError),
    Admission(Unavailable),
}

impl std::fmt::Display for TurnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(error) => error.fmt(f),
            Self::Admission(error) => error.fmt(f),
        }
    }
}

/// One turn of a reader: read from the stored checkpoint, hand the batch to admission,
/// and acknowledge only what admission stored. This is the order every reader keeps;
/// an adapter supplies `read` and `acknowledge` and nothing else.
///
/// A process may stop between any two steps. Before admission, nothing is stored and
/// the records come again. After admission and before the acknowledgement, the
/// records come again and admission knows them.
pub async fn turn<R, A>(
    reader: &mut R,
    admission: &A,
    lease: &Lease,
    limit: usize,
) -> Result<Turn, TurnError>
where
    R: SourceReader + ?Sized,
    A: Admission + ?Sized,
{
    let stored = match admission
        .checkpoint(lease)
        .await
        .map_err(TurnError::Admission)?
    {
        Place::Held { sequence, position } => Checkpoint { sequence, position },
        Place::Paused => return Ok(Turn::Paused),
        Place::Lost => return Ok(Turn::Fenced),
    };
    let limit = limit.clamp(1, MAX_BATCH_RECORDS);
    let mut gap = None;
    let read = match reader
        .read(stored.position.as_ref(), limit)
        .await
        .map_err(TurnError::Read)?
    {
        Read::Gone { reason } => {
            gap = Some(Gap {
                after: stored.position.clone(),
                reason,
            });
            reader.read(None, limit).await.map_err(TurnError::Read)?
        }
        read => read,
    };
    let (records, checkpoint, scope) = match read {
        Read::Idle if gap.is_none() => return Ok(Turn::Idle),
        // The present is empty: still a batch, so the gap is recorded.
        Read::Idle => (Vec::new(), None, Scope::Changes),
        Read::Records {
            records,
            checkpoint,
            scope,
        } => (records, checkpoint, scope),
        Read::Gone { reason } => {
            return Err(TurnError::Read(ReadError(format!(
                "the source cannot be read from the start: {reason}"
            ))))
        }
    };
    let keys: Vec<String> = records
        .iter()
        .map(|record| record.key().to_owned())
        .collect();
    let batch = Batch {
        contract: INTAKE_CONTRACT_VERSION,
        tenant: lease.tenant,
        source: lease.source,
        order: Order::Reader {
            generation: lease.generation,
            after: stored.sequence,
        },
        scope,
        checkpoint: checkpoint.clone(),
        gap,
        records,
        omitted: Vec::new(),
    };
    let admitted = admission.admit(batch).await.map_err(TurnError::Admission)?;
    let outcome = match admitted {
        Admitted::Stored(stored) => Turn::Admitted(stored),
        Admitted::Duplicate => Turn::Repeated,
        Admitted::Fenced { .. } => return Ok(Turn::Fenced),
        Admitted::Behind { .. } => return Ok(Turn::Behind),
        Admitted::Paused => return Ok(Turn::Paused),
        Admitted::Refused(refusal) => return Ok(Turn::Refused(refusal)),
    };
    // Stored. A failed acknowledgement only means the records come again.
    let _ = reader
        .acknowledge(Durable {
            checkpoint: checkpoint.as_ref(),
            keys: &keys,
            _made_by_turn: (),
        })
        .await;
    Ok(outcome)
}
