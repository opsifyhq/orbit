//! A reference admission in memory, fake other sides, and the suite a reader passes.
//!
//! [`ReferenceAdmission`] is the contract's meaning of "admitted", written down as
//! code. The store's PostgreSQL admission answers every batch the same way; both run
//! the suite through [`AdmissionUnderTest`].
//! The fakes are shaped like the systems the contract has to fit (a log, a queue, a
//! resource API, a poll) and use no client library. [`assert_source_contract`] runs
//! one reader through every stop a process can make; #745 and #746 run it against
//! their adapters.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use orbit_domain::canonical_checksum;
use serde_json::{json, Value};
use uuid::Uuid;

use super::*;

/// One stored state.
#[derive(Debug, Clone, PartialEq)]
pub struct StateRow {
    pub revision: Revision,
    pub present: bool,
    pub attention: bool,
    pub payload: Value,
}

/// Everything admission holds for one source.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Picture {
    pub states: BTreeMap<String, StateRow>,
    pub events: BTreeMap<String, Value>,
    /// Keys with open work. At most one per key.
    pub open_work: BTreeSet<String>,
    /// How often work was opened, in all.
    pub work_opened: usize,
    pub gaps: Vec<Gap>,
    pub rejected: Vec<RecordRefusal>,
    pub checkpoint: Checkpoint,
}

struct Source {
    tenant: Uuid,
    descriptor: SourceDescriptor,
    generation: u64,
    /// Whether the generation is a reader's. Another configuration ends it.
    held: bool,
    paused: bool,
    /// The digest of the batch that made the latest checkpoint.
    last_batch: Option<String>,
    deliveries: BTreeSet<String>,
    snapshot: Option<(String, BTreeSet<String>)>,
    picture: Picture,
}

#[derive(Default)]
struct Inner {
    sources: BTreeMap<Uuid, Source>,
    unavailable: usize,
    admitted: usize,
}

/// Admission as the contract means it, in memory. One lock stands for one transaction.
#[derive(Default)]
pub struct ReferenceAdmission {
    inner: Mutex<Inner>,
}

impl ReferenceAdmission {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a source. Its descriptor is validated: an inconsistent one is not a
    /// source.
    pub fn add_source(
        &self,
        tenant: Uuid,
        descriptor: SourceDescriptor,
    ) -> Result<Uuid, DescriptorError> {
        descriptor.validate()?;
        let id = Uuid::now_v7();
        self.inner.lock().unwrap().sources.insert(
            id,
            Source {
                tenant,
                descriptor,
                generation: 0,
                held: false,
                paused: false,
                last_batch: None,
                deliveries: BTreeSet::new(),
                snapshot: None,
                picture: Picture::default(),
            },
        );
        Ok(id)
    }

    /// Take the source's lease: every earlier one is fenced from now on.
    pub fn take_lease(&self, source: Uuid) -> Lease {
        let mut inner = self.inner.lock().unwrap();
        let entry = inner.sources.get_mut(&source).expect("a registered source");
        entry.generation += 1;
        entry.held = true;
        Lease {
            tenant: entry.tenant,
            source,
            generation: entry.generation,
        }
    }

    /// Pause the source or let it go on. Its lease and its place stay as they are.
    pub fn pause(&self, source: Uuid, paused: bool) {
        let mut inner = self.inner.lock().unwrap();
        let entry = inner.sources.get_mut(&source).expect("a registered source");
        entry.paused = paused;
    }

    /// Another configuration: whoever reads is fenced. The place is kept, or given up
    /// for a stated reason, and then that is a gap.
    pub fn reconfigure(&self, source: Uuid, start_over: Option<&str>) {
        let mut inner = self.inner.lock().unwrap();
        let entry = inner.sources.get_mut(&source).expect("a registered source");
        entry.generation += 1;
        entry.held = false;
        if let Some(reason) = start_over {
            entry.picture.gaps.push(Gap {
                after: entry.picture.checkpoint.position.take(),
                reason: reason.to_owned(),
            });
        }
    }

    /// Answer the next `calls` calls with [`Unavailable`].
    pub fn fail_next(&self, calls: usize) {
        self.inner.lock().unwrap().unavailable = calls;
    }

    pub fn picture(&self, source: Uuid) -> Picture {
        self.inner.lock().unwrap().sources[&source].picture.clone()
    }

    /// Batches that were stored, over all sources.
    pub fn admitted(&self) -> usize {
        self.inner.lock().unwrap().admitted
    }

    /// Somebody finished the work on `key`.
    pub fn close_work(&self, source: Uuid, key: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        inner
            .sources
            .get_mut(&source)
            .is_some_and(|entry| entry.picture.open_work.remove(key))
    }
}

impl Inner {
    fn available(&mut self) -> Result<(), Unavailable> {
        if self.unavailable > 0 {
            self.unavailable -= 1;
            return Err(Unavailable("storage is down".into()));
        }
        Ok(())
    }
}

fn store(picture: &mut Picture, record: Record, stored: &mut Stored) {
    let mut open = |picture: &mut Picture, key: &str| {
        if picture.open_work.insert(key.to_owned()) {
            picture.work_opened += 1;
            stored.work_opened += 1;
        }
    };
    match record {
        Record::Event {
            key,
            attention,
            payload,
            ..
        } => {
            if picture.events.contains_key(&key) {
                stored.unchanged += 1;
                return;
            }
            if attention {
                open(picture, &key);
            }
            picture.events.insert(key, payload);
            stored.changed += 1;
        }
        Record::State {
            key,
            revision,
            present,
            attention,
            payload,
        } => {
            let known = picture.states.get(&key).is_some_and(|row| {
                state_is_known((&row.revision, row.present), (&revision, present))
            });
            if known {
                stored.unchanged += 1;
                return;
            }
            if attention && present {
                open(picture, &key);
            }
            picture.states.insert(
                key,
                StateRow {
                    revision,
                    present,
                    attention,
                    payload,
                },
            );
            stored.changed += 1;
        }
    }
}

#[async_trait]
impl Admission for ReferenceAdmission {
    async fn checkpoint(&self, lease: &Lease) -> Result<Place, Unavailable> {
        let mut inner = self.inner.lock().unwrap();
        inner.available()?;
        let held = inner.sources.get(&lease.source).filter(|entry| {
            entry.held && entry.tenant == lease.tenant && entry.generation == lease.generation
        });
        Ok(match held {
            Some(entry) if entry.paused => Place::Paused,
            Some(entry) => Place::held(entry.picture.checkpoint.clone()),
            None => Place::Lost,
        })
    }

    async fn admit(&self, batch: Batch) -> Result<Admitted, Unavailable> {
        let mut inner = self.inner.lock().unwrap();
        inner.available()?;
        let Some(entry) = inner.sources.get_mut(&batch.source) else {
            return Ok(Admitted::Refused(BatchRefusal::UnknownSource));
        };
        if let Some(refusal) = batch.refusal(entry.tenant, &entry.descriptor) {
            return Ok(Admitted::Refused(refusal));
        }
        let digest = canonical_checksum(&batch);
        match &batch.order {
            Order::Reader { generation, after } => {
                // A generation that nobody holds is nobody's to write under.
                if !entry.held || *generation != entry.generation {
                    return Ok(Admitted::Fenced {
                        generation: entry.generation,
                    });
                }
                let latest = entry.picture.checkpoint.sequence;
                if *after != latest {
                    let repeated = after.checked_add(1) == Some(latest)
                        && entry.last_batch.as_deref() == Some(digest.as_str());
                    return Ok(if repeated {
                        Admitted::Duplicate
                    } else {
                        Admitted::Behind {
                            sequence: latest,
                            position: entry.picture.checkpoint.position.clone(),
                        }
                    });
                }
            }
            Order::Delivery { id } => {
                if entry.deliveries.contains(id) {
                    return Ok(Admitted::Duplicate);
                }
            }
        }
        // Last: what was stored before is safe, also while the source is paused.
        if entry.paused {
            return Ok(Admitted::Paused);
        }

        // From here on everything is one transaction: it cannot fail half-way.
        let mut stored = Stored::default();
        let descriptor = entry.descriptor.clone();
        let mut named = Vec::new();
        let refusals = batch.record_refusals(&descriptor);
        for (index, (record, refusal)) in batch.records.into_iter().zip(refusals).enumerate() {
            // A thing that was named exists, also when its record cannot be stored.
            if refusal != Some(RecordRefusal::InvalidKey) {
                named.push(record.key().to_owned());
            }
            if let Some(refusal) = refusal {
                entry.picture.rejected.push(refusal);
                stored.rejected.push(Rejected { index, refusal });
                continue;
            }
            store(&mut entry.picture, record, &mut stored);
        }
        // A position gap invalidates every partial page from the old list.
        if batch.gap.is_some() {
            entry.snapshot = None;
        }
        match batch.scope {
            // What arrives while a picture is being drawn is not in any of its
            // parts, and is not gone either: a delivery, or a change the reader
            // hands over in between.
            Scope::Changes => {
                if let Some((_, seen)) = entry.snapshot.as_mut() {
                    seen.extend(named);
                }
            }
            Scope::Snapshot { id, last } => {
                // A part of another picture than the one in progress starts over: the
                // reader that drew the old one is gone.
                if entry.snapshot.as_ref().is_none_or(|(open, _)| *open != id) {
                    entry.snapshot = Some((id, BTreeSet::new()));
                }
                let seen = &mut entry.snapshot.as_mut().expect("just set").1;
                seen.extend(named);
                if last {
                    let (_, seen) = entry.snapshot.take().expect("just set");
                    for (key, row) in &mut entry.picture.states {
                        if row.present && !seen.contains(key) {
                            row.present = false;
                            stored.gone += 1;
                        }
                    }
                }
            }
        }
        match batch.order {
            Order::Reader { .. } => {
                entry.picture.checkpoint.sequence += 1;
                // A gap forgets the position that could not be resumed from.
                if batch.checkpoint.is_some() || batch.gap.is_some() {
                    entry.picture.checkpoint.position = batch.checkpoint;
                }
                entry.last_batch = Some(digest);
                stored.sequence = Some(entry.picture.checkpoint.sequence);
            }
            Order::Delivery { id } => {
                entry.deliveries.insert(id);
            }
        }
        if let Some(gap) = batch.gap {
            entry.picture.gaps.push(gap);
        }
        inner.admitted += 1;
        Ok(Admitted::Stored(stored))
    }
}

/// The descriptors of the systems the contract has to fit. The compatibility
/// requirements of ADR 0024, as values that are validated by a test.
pub mod shapes {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn descriptor(
        kind: &str,
        records: RecordKind,
        modes: &[IntakeMode],
        revisions: Revisions,
        positions: bool,
        redelivery: Redelivery,
        acknowledgement: Acknowledgement,
        detects_loss: bool,
    ) -> SourceDescriptor {
        SourceDescriptor {
            contract: INTAKE_CONTRACT_VERSION,
            kind: kind.into(),
            records,
            modes: modes.to_vec(),
            revisions,
            positions,
            redelivery,
            acknowledgement,
            detects_loss,
        }
    }

    /// List and watch of a resource API. A `resourceVersion` is a token; a watch that
    /// fell behind compaction is told so (`410 Gone`) and lists again.
    pub fn kubernetes() -> SourceDescriptor {
        descriptor(
            "kubernetes.watch",
            RecordKind::State,
            &[IntakeMode::ScheduledRead, IntakeMode::ResumableWatch],
            Revisions::Opaque,
            true,
            Redelivery::FromPosition,
            Acknowledgement::None,
            true,
        )
    }

    /// An inbound webhook: the sender's delivery id is the key, the answer to the
    /// request is the acknowledgement.
    pub fn webhook() -> SourceDescriptor {
        descriptor(
            "webhook",
            RecordKind::Event,
            &[IntakeMode::Push],
            Revisions::None,
            false,
            Redelivery::SenderRetries,
            Acknowledgement::Response,
            false,
        )
    }

    /// A sender that does not try again: what it sends while nobody receives is lost
    /// and nobody knows.
    pub fn webhook_without_retry() -> SourceDescriptor {
        SourceDescriptor {
            kind: "webhook.once".into(),
            redelivery: Redelivery::Never,
            ..webhook()
        }
    }

    /// A partitioned log: the key is `topic:partition:offset`, the position is the
    /// set of offsets, committed after admission. Retention is the loss it detects.
    pub fn kafka() -> SourceDescriptor {
        descriptor(
            "kafka",
            RecordKind::Event,
            &[IntakeMode::ResumableWatch],
            Revisions::None,
            true,
            Redelivery::FromPosition,
            Acknowledgement::Position,
            true,
        )
    }

    /// A queue with manual acknowledgement and bounded prefetch.
    pub fn rabbitmq() -> SourceDescriptor {
        descriptor(
            "amqp",
            RecordKind::Event,
            &[IntakeMode::ResumableWatch],
            Revisions::None,
            false,
            Redelivery::UntilAcknowledged,
            Acknowledgement::PerRecord,
            false,
        )
    }

    /// `SyncFolderItems`: the key is the `ItemId`, the revision the `ChangeKey`, the
    /// position the `SyncState`. An invalid `SyncState` is the loss it detects.
    pub fn exchange() -> SourceDescriptor {
        descriptor(
            "exchange.sync",
            RecordKind::State,
            &[IntakeMode::ScheduledRead, IntakeMode::ResumableWatch],
            Revisions::Opaque,
            true,
            Redelivery::FromPosition,
            Acknowledgement::None,
            true,
        )
    }

    /// Today's poll of a team's issues: everything is read on a schedule, and the
    /// time of the last update orders two states of an issue.
    pub fn issue_poll() -> SourceDescriptor {
        descriptor(
            "issues.poll",
            RecordKind::State,
            &[IntakeMode::ScheduledRead],
            Revisions::Ordered,
            false,
            Redelivery::Never,
            Acknowledgement::None,
            false,
        )
    }

    pub fn all() -> Vec<SourceDescriptor> {
        vec![
            kubernetes(),
            webhook(),
            webhook_without_retry(),
            kafka(),
            rabbitmq(),
            exchange(),
            issue_poll(),
        ]
    }
}

/// Something outside ORBIT that readers connect to. A new connection stands for a
/// process that started again.
pub trait OtherSide {
    type Reader: SourceReader;
    fn connect(&self) -> Self::Reader;
    /// What the other side was told is safe: committed offsets, acknowledged
    /// messages. Zero for a side that is told nothing.
    fn acknowledged(&self) -> usize;
}

fn event(key: String, attention: bool) -> Record {
    Record::Event {
        payload: json!({ "n": key }),
        key,
        subject: None,
        attention,
    }
}

fn offset(position: &Position) -> Result<usize, ReadError> {
    position
        .0
        .parse()
        .map_err(|_| ReadError(format!("not an offset: {}", position.0)))
}

struct Log {
    records: Vec<Record>,
    /// Records before this one are gone (retention).
    earliest: usize,
    committed: usize,
}

/// A log like a Kafka partition: read from an offset, commit an offset.
#[derive(Clone)]
pub struct FakeLog(Arc<Mutex<Log>>);

impl FakeLog {
    /// `records` events with distinct keys; every tenth needs attention.
    pub fn with(records: usize) -> Self {
        let records = (0..records)
            .map(|n| event(format!("orders:0:{n}"), n % 10 == 0))
            .collect();
        Self(Arc::new(Mutex::new(Log {
            records,
            earliest: 0,
            committed: 0,
        })))
    }

    /// Retention removed everything before `offset`.
    pub fn retain_from(&self, offset: usize) {
        self.0.lock().unwrap().earliest = offset;
    }

    pub fn committed(&self) -> usize {
        self.0.lock().unwrap().committed
    }
}

pub struct LogReader(Arc<Mutex<Log>>);

#[async_trait]
impl SourceReader for LogReader {
    fn descriptor(&self) -> SourceDescriptor {
        shapes::kafka()
    }

    async fn read(&mut self, from: Option<&Position>, limit: usize) -> Result<Read, ReadError> {
        let log = self.0.lock().unwrap();
        // The present of a log is the oldest record it still has.
        let start = match from {
            Some(position) => offset(position)?,
            None => log.earliest,
        };
        if start < log.earliest {
            return Ok(Read::Gone {
                reason: format!("offset {start} is out of range"),
            });
        }
        let end = log.records.len().min(start + limit);
        if start >= end {
            return Ok(Read::Idle);
        }
        Ok(Read::Records {
            records: log.records[start..end].to_vec(),
            checkpoint: Some(Position(end.to_string())),
            scope: Scope::Changes,
        })
    }

    async fn acknowledge(&mut self, durable: Durable<'_>) -> Result<(), ReadError> {
        if let Some(position) = durable.checkpoint {
            self.0.lock().unwrap().committed = offset(position)?;
        }
        Ok(())
    }
}

impl OtherSide for FakeLog {
    type Reader = LogReader;
    fn connect(&self) -> LogReader {
        LogReader(self.0.clone())
    }
    fn acknowledged(&self) -> usize {
        self.committed()
    }
}

#[derive(Default)]
struct Queue {
    ready: VecDeque<Record>,
    /// Handed out and not acknowledged. Goes back to the front when the consumer's
    /// connection ends.
    unacknowledged: Vec<Record>,
    acknowledged: usize,
}

/// A queue like RabbitMQ with manual acknowledgement: no position, every message is
/// held until it is acknowledged.
#[derive(Clone)]
pub struct FakeQueue(Arc<Mutex<Queue>>);

impl FakeQueue {
    pub fn with(messages: usize) -> Self {
        let ready = (0..messages)
            .map(|n| event(format!("msg-{n}"), n % 10 == 0))
            .collect();
        Self(Arc::new(Mutex::new(Queue {
            ready,
            ..Queue::default()
        })))
    }

    pub fn left(&self) -> usize {
        let queue = self.0.lock().unwrap();
        queue.ready.len() + queue.unacknowledged.len()
    }
}

pub struct QueueReader(Arc<Mutex<Queue>>);

#[async_trait]
impl SourceReader for QueueReader {
    fn descriptor(&self) -> SourceDescriptor {
        shapes::rabbitmq()
    }

    async fn read(&mut self, _from: Option<&Position>, limit: usize) -> Result<Read, ReadError> {
        let mut queue = self.0.lock().unwrap();
        // What was handed over and not acknowledged is handed over again first, as
        // after a requeue.
        if queue.unacknowledged.is_empty() {
            let take = limit.min(queue.ready.len());
            let next: Vec<Record> = queue.ready.drain(..take).collect();
            queue.unacknowledged = next;
        }
        if queue.unacknowledged.is_empty() {
            return Ok(Read::Idle);
        }
        Ok(Read::Records {
            records: queue.unacknowledged.clone(),
            checkpoint: None,
            scope: Scope::Changes,
        })
    }

    async fn acknowledge(&mut self, durable: Durable<'_>) -> Result<(), ReadError> {
        let mut queue = self.0.lock().unwrap();
        let before = queue.unacknowledged.len();
        queue
            .unacknowledged
            .retain(|record| !durable.keys.iter().any(|key| key == record.key()));
        queue.acknowledged += before - queue.unacknowledged.len();
        Ok(())
    }
}

impl OtherSide for FakeQueue {
    type Reader = QueueReader;
    fn connect(&self) -> QueueReader {
        // The connection of the consumer before ended: its messages are ready again.
        let mut queue = self.0.lock().unwrap();
        let held = std::mem::take(&mut queue.unacknowledged);
        for record in held.into_iter().rev() {
            queue.ready.push_front(record);
        }
        QueueReader(self.0.clone())
    }
    fn acknowledged(&self) -> usize {
        self.0.lock().unwrap().acknowledged
    }
}

#[derive(Default)]
struct Resources {
    /// The version of the whole collection; a token to everybody else.
    version: u64,
    objects: BTreeMap<String, (u64, bool)>,
    changes: Vec<(u64, String, Option<bool>)>,
    /// Changes at or before this version are compacted away.
    compacted: u64,
    lists: u64,
}

/// A resource API like Kubernetes: list everything, then watch from the version of
/// the list. Versions are tokens, and old ones are compacted.
#[derive(Clone, Default)]
pub struct FakeResources(Arc<Mutex<Resources>>);

impl FakeResources {
    pub fn with(objects: usize) -> Self {
        let side = Self::default();
        for n in 0..objects {
            side.set(&format!("pod-{n}"), false);
        }
        side
    }

    /// Create or change an object. `unhealthy` is what needs attention.
    pub fn set(&self, name: &str, unhealthy: bool) {
        let mut side = self.0.lock().unwrap();
        side.version += 1;
        let version = side.version;
        side.objects.insert(name.into(), (version, unhealthy));
        side.changes.push((version, name.into(), Some(unhealthy)));
    }

    pub fn delete(&self, name: &str) {
        let mut side = self.0.lock().unwrap();
        side.version += 1;
        let version = side.version;
        side.objects.remove(name);
        side.changes.push((version, name.into(), None));
    }

    /// Forget every change so far: a watch from an older version is refused.
    pub fn compact(&self) {
        let mut side = self.0.lock().unwrap();
        side.compacted = side.version;
        side.changes.clear();
    }
}

fn resource(name: &str, version: u64, state: Option<bool>) -> Record {
    Record::State {
        key: name.into(),
        revision: Revision::Opaque {
            value: format!("rv{version}"),
        },
        present: state.is_some(),
        attention: state == Some(true),
        payload: json!({ "unhealthy": state }),
    }
}

/// A picture that is handed over in parts.
struct Listing {
    id: String,
    rest: VecDeque<Record>,
    checkpoint: Option<Position>,
}

impl Listing {
    fn part(mut self, limit: usize) -> (Read, Option<Self>) {
        let take = limit.min(self.rest.len());
        let records: Vec<Record> = self.rest.drain(..take).collect();
        let last = self.rest.is_empty();
        let read = Read::Records {
            records,
            // Only the last part says where to go on: a picture that stops half-way
            // is drawn again.
            checkpoint: if last { self.checkpoint.clone() } else { None },
            scope: Scope::Snapshot {
                id: self.id.clone(),
                last,
            },
        };
        (read, (!last).then_some(self))
    }
}

pub struct ResourceReader {
    side: Arc<Mutex<Resources>>,
    listing: Option<Listing>,
}

#[async_trait]
impl SourceReader for ResourceReader {
    fn descriptor(&self) -> SourceDescriptor {
        shapes::kubernetes()
    }

    async fn read(&mut self, from: Option<&Position>, limit: usize) -> Result<Read, ReadError> {
        let mut side = self.side.lock().unwrap();
        let Some(position) = from else {
            let listing = self.listing.take().unwrap_or_else(|| {
                side.lists += 1;
                Listing {
                    id: format!("list-{}", side.lists),
                    rest: side
                        .objects
                        .iter()
                        .map(|(name, (version, unhealthy))| {
                            resource(name, *version, Some(*unhealthy))
                        })
                        .collect(),
                    checkpoint: Some(Position(side.version.to_string())),
                }
            });
            let (read, rest) = listing.part(limit);
            self.listing = rest;
            return Ok(read);
        };
        let version: u64 = position
            .0
            .parse()
            .map_err(|_| ReadError(format!("not a version: {}", position.0)))?;
        if version < side.compacted {
            return Ok(Read::Gone {
                reason: format!("too old resource version: {version}"),
            });
        }
        let changes: Vec<&(u64, String, Option<bool>)> = side
            .changes
            .iter()
            .filter(|(at, _, _)| *at > version)
            .take(limit)
            .collect();
        let Some((last, _, _)) = changes.last() else {
            return Ok(Read::Idle);
        };
        Ok(Read::Records {
            checkpoint: Some(Position(last.to_string())),
            records: changes
                .iter()
                .map(|(at, name, state)| resource(name, *at, *state))
                .collect(),
            scope: Scope::Changes,
        })
    }

    async fn acknowledge(&mut self, _durable: Durable<'_>) -> Result<(), ReadError> {
        // The API keeps nothing about who read what.
        Ok(())
    }
}

impl OtherSide for FakeResources {
    type Reader = ResourceReader;
    fn connect(&self) -> ResourceReader {
        ResourceReader {
            side: self.0.clone(),
            listing: None,
        }
    }
    fn acknowledged(&self) -> usize {
        0
    }
}

#[derive(Default)]
struct Issues {
    issues: BTreeMap<String, (u64, bool)>,
    changed: u64,
    polls: u64,
}

/// Today's scheduled read of a team's issues: no position, everything every time,
/// ordered by the time of the last update.
#[derive(Clone, Default)]
pub struct FakeIssues(Arc<Mutex<Issues>>);

impl FakeIssues {
    pub fn with(issues: usize) -> Self {
        let side = Self::default();
        for n in 0..issues {
            side.set(&format!("issue-{n}"), 1, n % 10 == 0);
        }
        side
    }

    pub fn set(&self, key: &str, updated: u64, open: bool) {
        let mut side = self.0.lock().unwrap();
        side.issues.insert(key.into(), (updated, open));
        side.changed += 1;
    }

    pub fn close(&self, key: &str) {
        let mut side = self.0.lock().unwrap();
        side.issues.remove(key);
        side.changed += 1;
    }
}

pub struct IssueReader {
    side: Arc<Mutex<Issues>>,
    listing: Option<Listing>,
    /// The state of the other side that this reader has handed over in full.
    read: Option<u64>,
    reading: u64,
}

#[async_trait]
impl SourceReader for IssueReader {
    fn descriptor(&self) -> SourceDescriptor {
        shapes::issue_poll()
    }

    async fn read(&mut self, _from: Option<&Position>, limit: usize) -> Result<Read, ReadError> {
        let mut side = self.side.lock().unwrap();
        let listing = match self.listing.take() {
            Some(listing) => listing,
            // Nothing changed since the last full read: a fake has no schedule.
            None if self.read == Some(side.changed) => return Ok(Read::Idle),
            None => {
                side.polls += 1;
                self.reading = side.changed;
                Listing {
                    id: format!("poll-{}", side.polls),
                    rest: side
                        .issues
                        .iter()
                        .map(|(key, (updated, open))| Record::State {
                            key: key.clone(),
                            revision: Revision::Ordered { value: *updated },
                            present: true,
                            attention: *open,
                            payload: json!({ "open": open }),
                        })
                        .collect(),
                    checkpoint: None,
                }
            }
        };
        let (read, rest) = listing.part(limit);
        if rest.is_none() {
            self.read = Some(self.reading);
        }
        self.listing = rest;
        Ok(read)
    }

    async fn acknowledge(&mut self, _durable: Durable<'_>) -> Result<(), ReadError> {
        Ok(())
    }
}

impl OtherSide for FakeIssues {
    type Reader = IssueReader;
    fn connect(&self) -> IssueReader {
        IssueReader {
            side: self.0.clone(),
            listing: None,
            read: None,
            reading: 0,
        }
    }
    fn acknowledged(&self) -> usize {
        0
    }
}

/// A reader whose acknowledgements can be lost or counted.
pub struct Lossy<R> {
    pub inner: R,
    /// Lose every acknowledgement whose number (from 1) divides by this. 1 loses all.
    pub lose_every: usize,
    pub reads: usize,
    pub asked: usize,
    pub passed_on: usize,
}

impl<R> Lossy<R> {
    pub fn new(inner: R, lose_every: usize) -> Self {
        Self {
            inner,
            lose_every,
            reads: 0,
            asked: 0,
            passed_on: 0,
        }
    }
}

#[async_trait]
impl<R: SourceReader> SourceReader for Lossy<R> {
    fn descriptor(&self) -> SourceDescriptor {
        self.inner.descriptor()
    }

    async fn read(&mut self, from: Option<&Position>, limit: usize) -> Result<Read, ReadError> {
        self.reads += 1;
        self.inner.read(from, limit).await
    }

    async fn acknowledge(&mut self, durable: Durable<'_>) -> Result<(), ReadError> {
        self.asked += 1;
        if self.lose_every > 0 && self.asked.is_multiple_of(self.lose_every) {
            return Err(ReadError("the acknowledgement did not arrive".into()));
        }
        self.passed_on += 1;
        self.inner.acknowledge(durable).await
    }
}

/// An admission the suite can set up and look into.
#[async_trait]
pub trait AdmissionUnderTest: Admission {
    /// An organization that sources can belong to.
    async fn tenant(&self) -> Uuid;
    async fn add_source(&self, tenant: Uuid, descriptor: &SourceDescriptor) -> Uuid;
    /// Take the source's lease from whoever holds it.
    async fn take_lease(&self, source: Uuid) -> Lease;
    async fn picture(&self, source: Uuid) -> Picture;
    /// Somebody finished the work on `key`. False when none was open.
    async fn close_work(&self, source: Uuid, key: &str) -> bool;
    /// Pause the source or let it go on.
    async fn pause(&self, source: Uuid, paused: bool);
    /// Another configuration. With a reason, reading starts over.
    async fn reconfigure(&self, source: Uuid, start_over: Option<&str>);
}

#[async_trait]
impl AdmissionUnderTest for ReferenceAdmission {
    async fn tenant(&self) -> Uuid {
        Uuid::now_v7()
    }
    async fn add_source(&self, tenant: Uuid, descriptor: &SourceDescriptor) -> Uuid {
        ReferenceAdmission::add_source(self, tenant, descriptor.clone())
            .expect("a consistent descriptor")
    }
    async fn take_lease(&self, source: Uuid) -> Lease {
        ReferenceAdmission::take_lease(self, source)
    }
    async fn picture(&self, source: Uuid) -> Picture {
        ReferenceAdmission::picture(self, source)
    }
    async fn close_work(&self, source: Uuid, key: &str) -> bool {
        ReferenceAdmission::close_work(self, source, key)
    }
    async fn pause(&self, source: Uuid, paused: bool) {
        ReferenceAdmission::pause(self, source, paused);
    }
    async fn reconfigure(&self, source: Uuid, start_over: Option<&str>) {
        ReferenceAdmission::reconfigure(self, source, start_over);
    }
}

/// Storage that is down: no call arrives.
struct Down;

#[async_trait]
impl Admission for Down {
    async fn checkpoint(&self, _: &Lease) -> Result<Place, Unavailable> {
        Err(Unavailable("storage is down".into()))
    }
    async fn admit(&self, _: Batch) -> Result<Admitted, Unavailable> {
        Err(Unavailable("storage is down".into()))
    }
}

/// Storage that goes down once the reader was told where to read from.
struct DownForBatches<'a, A>(&'a A);

#[async_trait]
impl<A: Admission> Admission for DownForBatches<'_, A> {
    async fn checkpoint(&self, lease: &Lease) -> Result<Place, Unavailable> {
        self.0.checkpoint(lease).await
    }
    async fn admit(&self, batch: Batch) -> Result<Admitted, Unavailable> {
        Down.admit(batch).await
    }
}

/// An admission that answers a reader with what was true a moment ago: the lease is
/// taken right after it was confirmed, or the checkpoint it hands out is not the
/// latest. What a reader does with the answer to `admit` is only seen this way.
struct Outdated<'a, A> {
    inner: &'a A,
    /// Take the source's lease once the reader was told that it holds it.
    take: Mutex<Option<Uuid>>,
    /// Pause the source once the reader was told that it may read.
    pause: Mutex<Option<Uuid>>,
    /// Hand out this checkpoint instead of the stored one.
    checkpoint: Option<Checkpoint>,
}

#[async_trait]
impl<A: AdmissionUnderTest> Admission for Outdated<'_, A> {
    async fn checkpoint(&self, lease: &Lease) -> Result<Place, Unavailable> {
        let answer = self.inner.checkpoint(lease).await?;
        let taken = self.take.lock().unwrap().take();
        if let Some(source) = taken {
            self.inner.take_lease(source).await;
        }
        let paused = self.pause.lock().unwrap().take();
        if let Some(source) = paused {
            self.inner.pause(source, true).await;
        }
        Ok(match (&self.checkpoint, answer) {
            (Some(other), Place::Held { .. }) => Place::held(other.clone()),
            (_, answer) => answer,
        })
    }

    async fn admit(&self, batch: Batch) -> Result<Admitted, Unavailable> {
        self.inner.admit(batch).await
    }
}

/// Turn until the reader has nothing more. Panics when it does not end.
pub async fn drain<R: SourceReader, A: Admission>(
    reader: &mut R,
    admission: &A,
    lease: &Lease,
    limit: usize,
) -> Vec<Turn> {
    let mut turns = Vec::new();
    for _ in 0..10_000 {
        match turn(reader, admission, lease, limit).await {
            Ok(Turn::Idle) => return turns,
            Ok(Turn::Behind) => {}
            Ok(Turn::Fenced) => panic!("fenced while draining"),
            Ok(Turn::Paused) => panic!("paused while draining"),
            Ok(Turn::Refused(refusal)) => panic!("refused while draining: {refusal}"),
            Ok(turn) => turns.push(turn),
            Err(error) => panic!("{error}"),
        }
    }
    panic!("the reader never ran out");
}

/// What is stored, without what legitimately differs between two runs: how many
/// batches there were, where reading stopped and how a picture was named.
fn content(picture: &Picture) -> (BTreeMap<String, StateRow>, BTreeMap<String, Value>, usize) {
    (
        picture.states.clone(),
        picture.events.clone(),
        picture.work_opened,
    )
}

/// The suite a reader passes. `make` gives a fresh other side with the same content
/// each time, and more than two batches of it at `limit` where it is told what is safe;
/// every case reads it through one stop a process can make, and what is
/// stored must be what an undisturbed read stores: nothing lost, nothing doubled.
///
/// The cases: an undisturbed read; every second acknowledgement lost; a stop after
/// reading and before admission; a stop after admission and before the
/// acknowledgement; storage down for one turn; a reader whose lease was taken,
/// before it read and between its read and its batch; a reader that works from a
/// checkpoint that is no longer the latest.
pub async fn assert_source_contract<S: OtherSide>(make: impl Fn() -> S, limit: usize) {
    assert_source_contract_with(&ReferenceAdmission::new(), make, limit).await;
}

/// The suite against another admission than the reference. Every case has a source of
/// its own, so one admission, and one database, serves them all.
pub async fn assert_source_contract_with<S: OtherSide, A: AdmissionUnderTest>(
    admission: &A,
    make: impl Fn() -> S,
    limit: usize,
) {
    let tenant = admission.tenant().await;
    let descriptor = make().connect().descriptor();
    descriptor
        .validate()
        .unwrap_or_else(|error| panic!("{}: {error}", descriptor.kind));
    let kind = descriptor.kind.clone();
    let start = || async {
        let source = admission.add_source(tenant, &descriptor).await;
        let lease = admission.take_lease(source).await;
        (source, lease)
    };
    // Every admitted batch of a reader counts the checkpoint one up.
    let batches = |picture: &Picture| picture.checkpoint.sequence;

    // Undisturbed. Everything else is compared with this.
    let side = make();
    let (source, lease) = start().await;
    let mut reader = side.connect();
    let turns = drain(&mut reader, admission, &lease, limit).await;
    assert!(!turns.is_empty(), "{kind}: the other side is empty");
    let expected = content(&admission.picture(source).await);
    assert!(
        admission.picture(source).await.rejected.is_empty(),
        "{kind}: the reader hands over records its own descriptor refuses"
    );
    // Reading again from where it stopped finds nothing and stores nothing.
    let before = admission.picture(source).await;
    assert_eq!(
        turn(&mut reader, admission, &lease, limit).await,
        Ok(Turn::Idle),
        "{kind}"
    );
    assert_eq!(admission.picture(source).await, before, "{kind}");
    let told = side.acknowledged();

    // Every second acknowledgement is lost.
    let side = make();
    let (source, lease) = start().await;
    let mut reader = Lossy::new(side.connect(), 2);
    drain(&mut reader, admission, &lease, limit).await;
    assert_eq!(
        content(&admission.picture(source).await),
        expected,
        "{kind}: a lost acknowledgement lost or doubled a record"
    );

    // A stop after reading and before admission: nothing is stored, nothing is
    // acknowledged, and the next process reads it again.
    let side = make();
    let (source, lease) = start().await;
    let mut reader = side.connect();
    assert!(
        !matches!(reader.read(None, limit).await, Ok(Read::Idle)),
        "{kind}"
    );
    drop(reader);
    assert_eq!(
        side.acknowledged(),
        0,
        "{kind}: reading told the other side that something is safe"
    );
    drain(&mut side.connect(), admission, &lease, limit).await;
    assert_eq!(
        content(&admission.picture(source).await),
        expected,
        "{kind}: a stop before admission lost or doubled a record"
    );

    // A stop after admission and before the acknowledgement: stored once, and the
    // next process is not held up by what comes again.
    let side = make();
    let (source, lease) = start().await;
    let mut reader = Lossy::new(side.connect(), 1);
    let first = turn(&mut reader, admission, &lease, limit).await;
    assert!(matches!(first, Ok(Turn::Admitted(_))), "{kind}: {first:?}");
    assert_eq!((reader.asked, reader.passed_on), (1, 0), "{kind}");
    drop(reader);
    drain(&mut side.connect(), admission, &lease, limit).await;
    assert_eq!(
        content(&admission.picture(source).await),
        expected,
        "{kind}: a stop before the acknowledgement lost or doubled a record"
    );
    assert_eq!(side.acknowledged(), told, "{kind}");

    // Storage is down for one turn: an error, nothing acknowledged, nothing lost.
    let side = make();
    let (source, lease) = start().await;
    let mut reader = Lossy::new(side.connect(), 0);
    // The checkpoint is read, the batch is not stored.
    let batch_lost = {
        let stored = admission
            .checkpoint(&lease)
            .await
            .unwrap()
            .checkpoint()
            .unwrap();
        let read = reader.read(stored.position.as_ref(), limit).await.unwrap();
        let Read::Records {
            records,
            checkpoint,
            scope,
        } = read
        else {
            panic!("{kind}: nothing to read");
        };
        DownForBatches(admission)
            .admit(Batch {
                contract: INTAKE_CONTRACT_VERSION,
                omitted: vec![],
                tenant,
                source,
                order: Order::Reader {
                    generation: lease.generation,
                    after: stored.sequence,
                },
                scope,
                checkpoint,
                gap: None,
                records,
            })
            .await
    };
    assert!(batch_lost.is_err(), "{kind}");
    for down in [
        turn(&mut reader, &Down, &lease, limit).await,
        turn(
            &mut side.connect(),
            &DownForBatches(admission),
            &lease,
            limit,
        )
        .await,
    ] {
        assert!(matches!(down, Err(TurnError::Admission(_))), "{kind}");
    }
    assert_eq!(reader.asked, 0, "{kind}: acknowledged without an answer");
    assert_eq!(batches(&admission.picture(source).await), 0, "{kind}");
    drop(reader);
    drain(&mut side.connect(), admission, &lease, limit).await;
    assert_eq!(
        content(&admission.picture(source).await),
        expected,
        "{kind}: an outage of storage lost or doubled a record"
    );

    // A reader whose lease was taken: it stores nothing and acknowledges nothing,
    // whether it notices before reading or only when it hands over.
    let side = make();
    let (source, old) = start().await;
    let mut stale = Lossy::new(side.connect(), 0);
    let stored = admission
        .checkpoint(&old)
        .await
        .unwrap()
        .checkpoint()
        .unwrap();
    let read = stale.read(stored.position.as_ref(), limit).await.unwrap();
    let new = admission.take_lease(source).await;
    if let Read::Records {
        records,
        checkpoint,
        scope,
    } = read
    {
        let answer = admission
            .admit(Batch {
                contract: INTAKE_CONTRACT_VERSION,
                omitted: vec![],
                tenant,
                source,
                order: Order::Reader {
                    generation: old.generation,
                    after: stored.sequence,
                },
                scope,
                checkpoint,
                gap: None,
                records,
            })
            .await
            .unwrap();
        assert_eq!(
            answer,
            Admitted::Fenced {
                generation: new.generation
            },
            "{kind}"
        );
        assert!(!answer.durable(), "{kind}");
    }
    assert_eq!(
        turn(&mut stale, admission, &old, limit).await,
        Ok(Turn::Fenced),
        "{kind}"
    );
    assert_eq!(stale.asked, 0, "{kind}: a fenced reader acknowledged");
    assert_eq!(
        batches(&admission.picture(source).await),
        0,
        "{kind}: a fenced reader stored"
    );
    assert_eq!(
        admission.picture(source).await,
        Picture::default(),
        "{kind}"
    );
    drop(stale);
    drain(&mut side.connect(), admission, &new, limit).await;
    assert_eq!(
        content(&admission.picture(source).await),
        expected,
        "{kind}: a takeover lost or doubled a record"
    );

    // The lease is taken after the reader was told that it holds it: the batch is
    // answered "fenced", and the reader acknowledges nothing.
    let side = make();
    let (source, old) = start().await;
    let mut stale = Lossy::new(side.connect(), 0);
    let moment = Outdated {
        inner: admission,
        take: Mutex::new(Some(source)),
        pause: Mutex::new(None),
        checkpoint: None,
    };
    assert_eq!(
        turn(&mut stale, &moment, &old, limit).await,
        Ok(Turn::Fenced),
        "{kind}"
    );
    assert_eq!(
        stale.asked, 0,
        "{kind}: acknowledged a batch that was fenced"
    );
    assert_eq!(batches(&admission.picture(source).await), 0, "{kind}");
    assert_eq!(side.acknowledged(), 0, "{kind}");

    // A pause, after the first batch. A reader that asks is not sent to the other side,
    // and one that has read already stores and acknowledges nothing. The lease and the
    // place stay, so the same lease goes on where it was.
    let side = make();
    let (source, lease) = start().await;
    let first = turn(&mut side.connect(), admission, &lease, limit).await;
    assert!(matches!(first, Ok(Turn::Admitted(_))), "{kind}: {first:?}");
    let before = (
        admission.checkpoint(&lease).await.unwrap(),
        admission.picture(source).await,
        side.acknowledged(),
    );
    assert!(matches!(before.0, Place::Held { .. }), "{kind}");
    if turns.len() >= 2 {
        let mut reader = Lossy::new(side.connect(), 0);
        let moment = Outdated {
            inner: admission,
            take: Mutex::new(None),
            pause: Mutex::new(Some(source)),
            checkpoint: None,
        };
        assert_eq!(
            turn(&mut reader, &moment, &lease, limit).await,
            Ok(Turn::Paused),
            "{kind}"
        );
        assert_eq!(reader.asked, 0, "{kind}: acknowledged while paused");
    }
    admission.pause(source, true).await;
    let mut reader = Lossy::new(side.connect(), 0);
    assert_eq!(
        turn(&mut reader, admission, &lease, limit).await,
        Ok(Turn::Paused),
        "{kind}"
    );
    assert_eq!(
        (reader.reads, reader.asked),
        (0, 0),
        "{kind}: read while paused"
    );
    drop(reader);
    admission.pause(source, false).await;
    assert_eq!(
        (
            admission.checkpoint(&lease).await.unwrap(),
            admission.picture(source).await,
            side.acknowledged(),
        ),
        before,
        "{kind}: a pause moved something"
    );
    drain(&mut side.connect(), admission, &lease, limit).await;
    assert_eq!(
        content(&admission.picture(source).await),
        expected,
        "{kind}: a pause lost or doubled a record"
    );

    // Another configuration fences whoever reads. Reading goes on from the same place,
    // or starts over, and then what is not known is on record as a gap.
    for start_over in [None, Some("another scope")] {
        let side = make();
        let (source, old) = start().await;
        turn(&mut side.connect(), admission, &old, limit)
            .await
            .unwrap();
        let place = admission
            .checkpoint(&old)
            .await
            .unwrap()
            .checkpoint()
            .unwrap();
        admission.reconfigure(source, start_over).await;
        assert_eq!(
            turn(&mut side.connect(), admission, &old, limit).await,
            Ok(Turn::Fenced),
            "{kind}"
        );
        let new = admission.take_lease(source).await;
        let now = admission
            .checkpoint(&new)
            .await
            .unwrap()
            .checkpoint()
            .unwrap();
        assert_eq!(now.sequence, place.sequence, "{kind}");
        let gaps = admission.picture(source).await.gaps;
        match start_over {
            None => {
                assert_eq!((now.position, gaps), (place.position, vec![]), "{kind}");
                drain(&mut side.connect(), admission, &new, limit).await;
                assert_eq!(
                    content(&admission.picture(source).await),
                    expected,
                    "{kind}"
                );
            }
            Some(reason) => {
                assert_eq!(now.position, None, "{kind}");
                let gap = Gap {
                    after: place.position,
                    reason: reason.into(),
                };
                assert_eq!(gaps, [gap], "{kind}");
            }
        }
    }

    // A reader that works from a checkpoint that is no longer the latest: its batch
    // is not stored and not acknowledged. Needs a source of more than one batch.
    if turns.len() >= 2 {
        let side = make();
        let (source, lease) = start().await;
        let mut reader = side.connect();
        for _ in 0..2 {
            let stored = turn(&mut reader, admission, &lease, limit).await;
            assert!(
                matches!(stored, Ok(Turn::Admitted(_))),
                "{kind}: {stored:?}"
            );
        }
        drop(reader);
        let before = (admission.picture(source).await, side.acknowledged());
        let mut late = Lossy::new(side.connect(), 0);
        let moment = Outdated {
            inner: admission,
            take: Mutex::new(None),
            pause: Mutex::new(None),
            checkpoint: Some(Checkpoint::default()),
        };
        assert_eq!(
            turn(&mut late, &moment, &lease, limit).await,
            Ok(Turn::Behind),
            "{kind}"
        );
        assert_eq!(
            late.asked, 0,
            "{kind}: acknowledged a batch that was not stored"
        );
        assert_eq!(
            (admission.picture(source).await, side.acknowledged()),
            before,
            "{kind}"
        );
        drop(late);
        drain(&mut side.connect(), admission, &lease, limit).await;
        assert_eq!(
            content(&admission.picture(source).await),
            expected,
            "{kind}: a reader behind the checkpoint lost or doubled a record"
        );
    }
}

/// A small generator with a fixed seed: a failure is the same failure again.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
    fn one_in(&mut self, n: u64) -> bool {
        self.roll(n) == 0
    }
}

fn any_record(dice: &mut Dice, descriptor: &SourceDescriptor) -> Record {
    let key = match dice.roll(25) {
        0 => String::new(),
        2 => "k".repeat(MAX_KEY_CHARS + 40),
        1 => "a\u{0}b".into(),
        _ => format!("k{}", dice.roll(8)),
    };
    let payload = match dice.roll(15) {
        0 => json!("x".repeat(MAX_RECORD_BYTES)),
        // Cannot be read again once it is inside a batch.
        2 => (0..126).fold(Value::Null, |inner, _| json!([inner])),
        // Valid JSON that `jsonb` does not hold.
        1 => json!({ "text": "a\u{0}b", "\u{0}": 1 }),
        n => json!({ "n": n, "half": 0.5 }),
    };
    // Now and then a record of the other kind.
    let event = (descriptor.records == RecordKind::Event) != dice.one_in(20);
    if event {
        return Record::Event {
            key,
            subject: dice.one_in(3).then(|| "customer\u{0}1".into()),
            attention: dice.one_in(2),
            payload,
        };
    }
    let value = dice.roll(6);
    let ordered = (descriptor.revisions != Revisions::Opaque) != dice.one_in(20);
    Record::State {
        key,
        revision: if ordered {
            // Also numbers a signed column does not hold.
            Revision::Ordered {
                value: if value == 5 { u64::MAX } else { value },
            }
        } else {
            Revision::Opaque {
                value: format!("rv\u{0}{value}"),
            }
        },
        present: !dice.one_in(4),
        attention: dice.one_in(2),
        payload,
    }
}

/// The same batches to both, in the same order: the same answer to each, and the same
/// content after each.
pub async fn assert_answers_like_the_reference<A: AdmissionUnderTest>(real: &A) {
    let tenant = real.tenant().await;
    let pushed = SourceDescriptor {
        kind: "issues.push".into(),
        modes: vec![IntakeMode::ScheduledRead, IntakeMode::Push],
        ..shapes::issue_poll()
    };
    let descriptors = [
        shapes::kubernetes(),
        shapes::kafka(),
        shapes::webhook(),
        shapes::issue_poll(),
        pushed,
    ];
    let mut answers: BTreeMap<&str, usize> = BTreeMap::new();
    let mut changes = [0_usize; 4];
    for (n, descriptor) in descriptors.iter().cycle().take(15).enumerate() {
        let seed = 0x9E37_79B9 + n as u64;
        let dice = &mut Dice(seed);
        let reference = ReferenceAdmission::new();
        let pairs = (
            reference.add_source(tenant, descriptor.clone()).unwrap(),
            real.add_source(tenant, descriptor).await,
        );
        // The source's id is part of a batch and differs between the two.
        let mut generation = 0;
        let mut last: Option<Batch> = None;
        for step in 0..60 {
            if dice.one_in(12) {
                generation = AdmissionUnderTest::take_lease(&reference, pairs.0)
                    .await
                    .generation;
                assert_eq!(real.take_lease(pairs.1).await.generation, generation);
            }
            if dice.one_in(6) {
                let key = format!("k{}", dice.roll(8));
                let closed = real.close_work(pairs.1, &key).await;
                assert_eq!(reference.close_work(pairs.0, &key), closed);
            }
            if dice.one_in(8) {
                // Pausing twice, or going on when nothing is paused, changes nothing.
                let paused = dice.one_in(3);
                reference.pause(pairs.0, paused);
                real.pause(pairs.1, paused).await;
            }
            if dice.one_in(25) {
                let start_over = dice.one_in(2).then_some("another scope");
                reference.reconfigure(pairs.0, start_over);
                real.reconfigure(pairs.1, start_over).await;
            }
            let sequence = reference.picture(pairs.0).checkpoint.sequence;
            let push =
                descriptor.has(IntakeMode::Push) && (descriptor.modes.len() == 1 || dice.one_in(2));
            let fresh = Batch {
                contract: INTAKE_CONTRACT_VERSION,
                omitted: vec![],
                tenant: if dice.one_in(40) { Uuid::nil() } else { tenant },
                source: pairs.0,
                order: if push {
                    Order::Delivery {
                        id: format!("d{}", dice.roll(40)),
                    }
                } else {
                    Order::Reader {
                        generation: generation.saturating_sub(u64::from(dice.one_in(15))),
                        after: match dice.roll(15) {
                            0 => sequence.saturating_sub(1),
                            1 => sequence + 1,
                            2 => u64::MAX,
                            _ => sequence,
                        },
                    }
                },
                scope: if !push && descriptor.has(IntakeMode::ScheduledRead) && !dice.one_in(3) {
                    Scope::Snapshot {
                        id: format!("p{}", dice.roll(2)),
                        last: dice.one_in(3),
                    }
                } else {
                    Scope::Changes
                },
                checkpoint: (!push && descriptor.positions && !dice.one_in(3))
                    .then(|| Position(format!("at\u{0}{step}"))),
                gap: (!push && descriptor.detects_loss && dice.one_in(8)).then(|| Gap {
                    after: Some(Position(format!("at{step}"))),
                    reason: "gone\u{0}".into(),
                }),
                records: (0..dice.roll(6))
                    .map(|_| any_record(dice, descriptor))
                    .collect(),
            };
            // Now and then the batch before comes again.
            let given = match &last {
                Some(before) if dice.one_in(6) => before.clone(),
                _ => fresh,
            };
            last = Some(given.clone());
            let expected = reference.admit(given.clone()).await.unwrap();
            let answer = real
                .admit(Batch {
                    source: pairs.1,
                    ..given.clone()
                })
                .await
                .unwrap();
            assert_eq!(answer, expected, "seed {seed} step {step}: {given:?}");
            assert_eq!(
                real.picture(pairs.1).await,
                reference.picture(pairs.0),
                "seed {seed} step {step}: {given:?}"
            );
            *answers
                .entry(match &answer {
                    Admitted::Stored(stored) => {
                        changes[0] += stored.gone;
                        changes[1] += stored.unchanged;
                        changes[2] += stored.work_opened;
                        changes[3] += stored.rejected.len();
                        "stored"
                    }
                    Admitted::Duplicate => "duplicate",
                    Admitted::Fenced { .. } => "fenced",
                    Admitted::Behind { .. } => "behind",
                    Admitted::Paused => "paused",
                    Admitted::Refused(_) => "refused",
                })
                .or_default() += 1;
        }
    }
    // The dice reached every answer and every kind of change, or this shows little.
    assert_eq!(answers.len(), 6, "{answers:?}");
    assert!(answers.values().all(|n| *n >= 5), "{answers:?}");
    assert!(changes.iter().all(|n| *n >= 10), "{changes:?}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delivery(tenant: Uuid, source: Uuid, id: &str, keys: &[&str]) -> Batch {
        Batch {
            contract: INTAKE_CONTRACT_VERSION,
            omitted: vec![],
            tenant,
            source,
            order: Order::Delivery { id: id.into() },
            scope: Scope::Changes,
            checkpoint: None,
            gap: None,
            records: keys
                .iter()
                .map(|key| event((*key).to_string(), true))
                .collect(),
        }
    }

    #[test]
    fn every_shape_is_a_consistent_descriptor_and_says_what_it_cannot_do() {
        for shape in shapes::all() {
            shape
                .validate()
                .unwrap_or_else(|error| panic!("{}: {error}", shape.kind));
            let again = SourceDescriptor::parse(&serde_json::to_value(&shape).unwrap()).unwrap();
            assert_eq!(again, shape);
        }
        // Only the sender that never tries again loses silently.
        let silent: Vec<String> = shapes::all()
            .into_iter()
            .filter(SourceDescriptor::loses_while_away)
            .map(|shape| shape.kind)
            .collect();
        assert_eq!(silent, ["webhook.once"]);
        // A read repairs the present for the state sources, never for events.
        let reconciled: Vec<String> = shapes::all()
            .into_iter()
            .filter(SourceDescriptor::reconciles)
            .map(|shape| shape.kind)
            .collect();
        assert_eq!(
            reconciled,
            ["kubernetes.watch", "exchange.sync", "issues.poll"]
        );
    }

    #[tokio::test]
    async fn every_fake_reader_passes_the_suite() {
        // A limit below the content, so every source needs several batches, and one
        // that does not divide it.
        for limit in [7, 100] {
            assert_source_contract(|| FakeLog::with(250), limit).await;
            assert_source_contract(|| FakeQueue::with(250), limit).await;
            assert_source_contract(|| FakeResources::with(60), limit).await;
            assert_source_contract(|| FakeIssues::with(60), limit).await;
        }
    }

    /// States coalesce: a thousand changes of fifty things are fifty rows, and a
    /// thing that needs attention all the time has one piece of open work.
    #[tokio::test]
    async fn fifty_flapping_resources_are_fifty_rows_and_at_most_fifty_pieces_of_work() {
        let side = FakeResources::with(50);
        let admission = ReferenceAdmission::new();
        let source = admission
            .add_source(Uuid::now_v7(), shapes::kubernetes())
            .unwrap();
        let lease = admission.take_lease(source);
        let mut reader = side.connect();
        drain(&mut reader, &admission, &lease, 500).await;
        for round in 0..20 {
            for n in 0..50 {
                side.set(&format!("pod-{n}"), round % 2 == 0);
            }
            // Read now and then, so several rounds arrive in one batch and others
            // in a batch of their own.
            if round % 3 == 0 {
                drain(&mut reader, &admission, &lease, 500).await;
            }
        }
        drain(&mut reader, &admission, &lease, 500).await;
        let picture = admission.picture(source);
        assert_eq!(picture.states.len(), 50);
        assert_eq!(picture.open_work.len(), 50);
        assert_eq!(picture.work_opened, 50, "one per thing, not one per change");
        assert!(picture
            .states
            .values()
            .all(|row| !row.attention && row.present));
        assert!(picture.events.is_empty() && picture.gaps.is_empty());

        // Work that was finished opens again when the thing needs attention again.
        assert!(admission.close_work(source, "pod-0"));
        side.set("pod-0", true);
        drain(&mut reader, &admission, &lease, 500).await;
        assert_eq!(admission.picture(source).work_opened, 51);
    }

    /// Events do not coalesce: a thousand records are a thousand rows however often
    /// each is handed over.
    #[tokio::test]
    async fn a_thousand_redelivered_records_are_a_thousand_rows() {
        for side in [true, false] {
            let admission = ReferenceAdmission::new();
            let (source, lease);
            if side {
                let log = FakeLog::with(1000);
                source = admission
                    .add_source(Uuid::now_v7(), shapes::kafka())
                    .unwrap();
                lease = admission.take_lease(source);
                // Three processes in a row; each loses every acknowledgement and
                // the second starts over from the first offset.
                drain(&mut Lossy::new(log.connect(), 1), &admission, &lease, 64).await;
                assert_eq!(log.committed(), 0);
                drain(&mut log.connect(), &admission, &lease, 64).await;
            } else {
                let queue = FakeQueue::with(1000);
                source = admission
                    .add_source(Uuid::now_v7(), shapes::rabbitmq())
                    .unwrap();
                lease = admission.take_lease(source);
                // Every third acknowledgement is lost: those messages come again.
                drain(&mut Lossy::new(queue.connect(), 3), &admission, &lease, 64).await;
                assert_eq!(queue.left(), 0, "everything was acknowledged in the end");
            }
            let picture = admission.picture(source);
            assert_eq!(picture.events.len(), 1000);
            assert_eq!(picture.work_opened, 100, "every tenth, once");
            assert!(picture.states.is_empty());
        }
    }

    #[tokio::test]
    async fn an_ordered_state_is_never_replaced_by_an_older_one() {
        let admission = ReferenceAdmission::new();
        let tenant = Uuid::now_v7();
        let source = admission.add_source(tenant, shapes::issue_poll()).unwrap();
        let lease = admission.take_lease(source);
        let side = FakeIssues::default();
        side.set("issue-1", 20, true);
        let mut reader = side.connect();
        drain(&mut reader, &admission, &lease, 10).await;
        // A stale answer of the provider: the issue as it was before.
        side.set("issue-1", 10, false);
        let turns = drain(&mut reader, &admission, &lease, 10).await;
        assert!(
            matches!(&turns[..], [Turn::Admitted(stored)] if stored.unchanged == 1 && stored.changed == 0),
            "{turns:?}"
        );
        let row = &admission.picture(source).states["issue-1"];
        assert_eq!(row.revision, Revision::Ordered { value: 20 });
        assert!(row.attention);
        // An issue that left the read is gone once the whole read was admitted.
        side.close("issue-1");
        side.set("issue-2", 5, false);
        drain(&mut reader, &admission, &lease, 10).await;
        let picture = admission.picture(source);
        assert!(!picture.states["issue-1"].present);
        assert!(picture.states["issue-2"].present);
    }

    /// What a finished picture removes, and what it must not remove.
    #[tokio::test]
    async fn a_picture_removes_only_what_nothing_reported() {
        let admission = ReferenceAdmission::new();
        let tenant = Uuid::now_v7();
        // States that are read on a schedule and also pushed: the setup ADR 0022
        // recommends for a push source.
        let pushed = SourceDescriptor {
            kind: "issues.push".into(),
            modes: vec![IntakeMode::ScheduledRead, IntakeMode::Push],
            ..shapes::issue_poll()
        };
        let source = admission.add_source(tenant, pushed).unwrap();
        let lease = admission.take_lease(source);
        let state = |key: &str, value: u64, payload: Value| Record::State {
            key: key.into(),
            revision: Revision::Ordered { value },
            present: true,
            attention: false,
            payload,
        };
        let part = |after: u64, id: &str, last: bool, records: Vec<Record>| Batch {
            contract: INTAKE_CONTRACT_VERSION,
            omitted: vec![],
            tenant,
            source,
            order: Order::Reader {
                generation: lease.generation,
                after,
            },
            scope: Scope::Snapshot {
                id: id.into(),
                last,
            },
            checkpoint: None,
            gap: None,
            records,
        };
        let gone = |answer: Admitted| match answer {
            Admitted::Stored(stored) => stored.gone,
            other => panic!("{other:?}"),
        };
        let all = ["a", "b", "c"]
            .map(|key| state(key, 1, Value::Null))
            .to_vec();
        assert_eq!(
            gone(admission.admit(part(0, "p1", true, all)).await.unwrap()),
            0
        );

        // A second picture in two parts. Between them a delivery reports a new key.
        // The last part names `b` with a payload that cannot be stored, and `c` not
        // at all.
        let first = part(1, "p2", false, vec![state("a", 1, Value::Null)]);
        assert_eq!(gone(admission.admit(first).await.unwrap()), 0);
        let delivery = Batch {
            order: Order::Delivery { id: "d-1".into() },
            scope: Scope::Changes,
            ..part(0, "", false, vec![state("d", 1, Value::Null)])
        };
        assert!(admission.admit(delivery).await.unwrap().durable());
        let too_big = state("b", 2, json!("x".repeat(MAX_RECORD_BYTES)));
        let answer = admission
            .admit(part(2, "p2", true, vec![too_big]))
            .await
            .unwrap();
        let Admitted::Stored(stored) = &answer else {
            panic!("{answer:?}");
        };
        assert_eq!(stored.rejected.len(), 1);
        assert_eq!(stored.gone, 1, "only `c`");
        let present = |key: &str| admission.picture(source).states[key].present;
        assert!(present("a"));
        assert!(
            present("b"),
            "it was named: its record was rejected, it exists"
        );
        assert!(present("d"), "reported while the picture was drawn");
        assert!(!present("c"));

        // `c` comes back at the revision it had: it is present again.
        let back = ["a", "b", "c", "d"]
            .map(|key| state(key, 1, Value::Null))
            .to_vec();
        let answer = admission.admit(part(3, "p3", true, back)).await.unwrap();
        assert!(
            matches!(&answer, Admitted::Stored(stored) if stored.changed == 1 && stored.gone == 0),
            "{answer:?}"
        );
        assert!(present("c"));
        // And through a reader: closed, read, opened again at the same time.
        let side = FakeIssues::default();
        side.set("issue-1", 20, true);
        let source = admission.add_source(tenant, shapes::issue_poll()).unwrap();
        let lease = admission.take_lease(source);
        let mut reader = side.connect();
        drain(&mut reader, &admission, &lease, 10).await;
        side.close("issue-1");
        drain(&mut reader, &admission, &lease, 10).await;
        assert!(!admission.picture(source).states["issue-1"].present);
        side.set("issue-1", 20, true);
        drain(&mut reader, &admission, &lease, 10).await;
        assert!(admission.picture(source).states["issue-1"].present);

        // A source that is not read on a schedule hands over no picture.
        let watch_only = SourceDescriptor {
            kind: "watch.only".into(),
            modes: vec![IntakeMode::ResumableWatch],
            ..shapes::kubernetes()
        };
        let source = admission.add_source(tenant, watch_only).unwrap();
        let lease = admission.take_lease(source);
        let mut picture = part(0, "p1", true, Vec::new());
        picture.source = source;
        picture.order = Order::Reader {
            generation: lease.generation,
            after: 0,
        };
        assert!(matches!(
            admission.admit(picture).await.unwrap(),
            Admitted::Refused(BatchRefusal::NotDeclared { .. })
        ));
    }

    /// What identifies a delivery or a picture can be stored by anything.
    #[test]
    fn an_id_has_no_control_characters() {
        let tenant = Uuid::now_v7();
        let mut batch = delivery(tenant, Uuid::now_v7(), "d\u{0}1", &["a"]);
        let malformed = |batch: &Batch, shape: &SourceDescriptor| {
            matches!(
                batch.refusal(tenant, shape),
                Some(BatchRefusal::Malformed(_))
            )
        };
        assert!(malformed(&batch, &shapes::webhook()));
        batch.order = Order::Delivery { id: "d-1".into() };
        assert_eq!(batch.refusal(tenant, &shapes::webhook()), None);
        batch.order = Order::Reader {
            generation: 1,
            after: 0,
        };
        for (id, refused) in [("p\u{0}1", true), ("p-1", false)] {
            batch.scope = Scope::Snapshot {
                id: id.into(),
                last: true,
            };
            assert_eq!(malformed(&batch, &shapes::kubernetes()), refused);
        }
    }

    /// What has no size of its own is bounded as well.
    #[test]
    fn revisions_subjects_and_gaps_are_bounded() {
        let long = "x".repeat(MAX_KEY_CHARS + 1);
        let revision = |value: &str| Record::State {
            key: "k".into(),
            revision: Revision::Opaque {
                value: value.into(),
            },
            present: true,
            attention: false,
            payload: Value::Null,
        };
        assert_eq!(revision("rv1").refusal(&shapes::kubernetes()), None);
        for value in ["", long.as_str()] {
            assert_eq!(
                revision(value).refusal(&shapes::kubernetes()),
                Some(RecordRefusal::TooLong)
            );
        }
        let subject = |subject: &str| Record::Event {
            key: "k".into(),
            subject: Some(subject.into()),
            attention: false,
            payload: Value::Null,
        };
        assert_eq!(subject("customer-1").refusal(&shapes::kafka()), None);
        assert_eq!(
            subject(&long).refusal(&shapes::kafka()),
            Some(RecordRefusal::TooLong)
        );
        let tenant = Uuid::now_v7();
        let mut batch = Batch {
            contract: INTAKE_CONTRACT_VERSION,
            omitted: vec![],
            tenant,
            source: Uuid::now_v7(),
            order: Order::Reader {
                generation: 1,
                after: 0,
            },
            scope: Scope::Changes,
            checkpoint: None,
            gap: Some(Gap {
                after: None,
                reason: "offset 10 is out of range".into(),
            }),
            records: Vec::new(),
        };
        assert_eq!(batch.refusal(tenant, &shapes::kafka()), None);
        batch.gap.as_mut().unwrap().reason = "x".repeat(MAX_REASON_CHARS + 1);
        assert!(matches!(
            batch.refusal(tenant, &shapes::kafka()),
            Some(BatchRefusal::Malformed(_))
        ));
    }

    /// A picture in parts only removes what it did not name once its last part is
    /// stored, and a picture that stopped half-way removes nothing.
    #[tokio::test]
    async fn a_picture_that_stops_half_way_removes_nothing() {
        let side = FakeResources::with(30);
        let admission = ReferenceAdmission::new();
        let source = admission
            .add_source(Uuid::now_v7(), shapes::kubernetes())
            .unwrap();
        let lease = admission.take_lease(source);
        drain(&mut side.connect(), &admission, &lease, 100).await;
        for n in 0..10 {
            side.delete(&format!("pod-{n}"));
        }
        side.compact();
        // The first reader stores one part of the new picture and stops.
        let mut reader = side.connect();
        let first = turn(&mut reader, &admission, &lease, 8).await.unwrap();
        assert!(
            matches!(first, Turn::Admitted(ref stored) if stored.gone == 0),
            "{first:?}"
        );
        drop(reader);
        let picture = admission.picture(source);
        assert_eq!(
            picture.states.values().filter(|row| row.present).count(),
            30
        );
        assert_eq!(
            picture.gaps.len(),
            1,
            "the loss is recorded with the first part"
        );
        assert_eq!(picture.checkpoint.position, None);
        // The next one draws it again from the start and finishes.
        drain(&mut side.connect(), &admission, &lease, 8).await;
        let picture = admission.picture(source);
        assert_eq!(picture.states.len(), 30, "what is gone stays known as gone");
        assert_eq!(
            picture.states.values().filter(|row| row.present).count(),
            20
        );
        assert_eq!(picture.gaps.len(), 1, "one loss, recorded once");
        assert!(picture.gaps[0].reason.contains("too old resource version"));
        assert_eq!(picture.gaps[0].after, Some(Position("30".into())));
        assert_eq!(picture.checkpoint.position, Some(Position("40".into())));
    }

    /// Retention on a log: what is gone is gone, and the record of the gap is the
    /// only thing that says so.
    #[tokio::test]
    async fn a_log_that_lost_records_says_so_and_goes_on() {
        let log = FakeLog::with(100);
        let admission = ReferenceAdmission::new();
        let source = admission
            .add_source(Uuid::now_v7(), shapes::kafka())
            .unwrap();
        let lease = admission.take_lease(source);
        let mut reader = log.connect();
        assert!(matches!(
            turn(&mut reader, &admission, &lease, 10).await,
            Ok(Turn::Admitted(_))
        ));
        log.retain_from(60);
        drain(&mut reader, &admission, &lease, 10).await;
        let picture = admission.picture(source);
        assert_eq!(
            picture.events.len(),
            10 + 40,
            "offsets 10 to 59 were never seen"
        );
        assert_eq!(picture.gaps.len(), 1);
        assert_eq!(picture.gaps[0].after, Some(Position("10".into())));
        assert_eq!(log.committed(), 100);
    }

    #[tokio::test]
    async fn a_delivery_is_stored_once_and_answered_by_what_admission_said() {
        let admission = ReferenceAdmission::new();
        let tenant = Uuid::now_v7();
        let source = admission.add_source(tenant, shapes::webhook()).unwrap();

        // Storage is down: the sender is asked to try again, and does.
        admission.fail_next(1);
        assert!(admission
            .admit(delivery(tenant, source, "d-1", &["evt-1"]))
            .await
            .is_err());
        let first = admission
            .admit(delivery(tenant, source, "d-1", &["evt-1"]))
            .await
            .unwrap();
        assert!(
            matches!(&first, Admitted::Stored(stored) if stored.changed == 1 && stored.sequence.is_none())
        );
        assert_eq!(delivery_answer(&first), DeliveryAnswer::Accepted);
        // The answer was lost and the sender sends it again: accepted, nothing new.
        let again = admission
            .admit(delivery(tenant, source, "d-1", &["evt-1"]))
            .await
            .unwrap();
        assert_eq!(again, Admitted::Duplicate);
        assert_eq!(delivery_answer(&again), DeliveryAnswer::Accepted);
        // Another delivery of the same event: stored as a delivery, the event is known.
        let other = admission
            .admit(delivery(tenant, source, "d-2", &["evt-1", "evt-2"]))
            .await
            .unwrap();
        assert!(
            matches!(&other, Admitted::Stored(stored) if stored.changed == 1 && stored.unchanged == 1 && stored.work_opened == 1)
        );
        let picture = admission.picture(source);
        assert_eq!(picture.events.len(), 2);
        assert_eq!(picture.work_opened, 2);
        assert_eq!(
            picture.checkpoint,
            Checkpoint::default(),
            "a delivery moves no position"
        );

        // Paused: nothing is stored and nothing is wrong with it, so it is asked for again.
        // What was stored before is still accepted.
        admission.pause(source, true);
        let early = delivery(tenant, source, "d-3", &["evt-3"]);
        let paused = admission.admit(early).await.unwrap();
        assert_eq!(paused, Admitted::Paused);
        assert!(!paused.durable());
        assert_eq!(delivery_answer(&paused), DeliveryAnswer::Retry);
        let known = delivery(tenant, source, "d-1", &["evt-1"]);
        let known = admission.admit(known).await.unwrap();
        assert_eq!(delivery_answer(&known), DeliveryAnswer::Accepted);
        admission.pause(source, false);
        assert_eq!(admission.picture(source), picture);

        // Refusals are a client error and store nothing, not even the delivery id.
        let other_tenant = delivery(Uuid::now_v7(), source, "d-3", &["evt-3"]);
        let refused = admission.admit(other_tenant).await.unwrap();
        assert_eq!(refused, Admitted::Refused(BatchRefusal::WrongTenant));
        assert_eq!(delivery_answer(&refused), DeliveryAnswer::Rejected);
        let unknown = admission
            .admit(delivery(tenant, Uuid::now_v7(), "d-3", &["evt-3"]))
            .await
            .unwrap();
        assert_eq!(unknown, Admitted::Refused(BatchRefusal::UnknownSource));
        let mut with_position = delivery(tenant, source, "d-3", &["evt-3"]);
        with_position.checkpoint = Some(Position("7".into()));
        assert!(matches!(
            admission.admit(with_position).await.unwrap(),
            Admitted::Refused(BatchRefusal::NotDeclared { .. })
        ));
        let mut as_reader = delivery(tenant, source, "d-3", &["evt-3"]);
        as_reader.order = Order::Reader {
            generation: 0,
            after: 0,
        };
        assert!(matches!(
            admission.admit(as_reader).await.unwrap(),
            Admitted::Refused(BatchRefusal::NotDeclared { .. })
        ));
        assert!(matches!(
            admission
                .admit(delivery(tenant, source, "d-3", &["evt-3"]))
                .await
                .unwrap(),
            Admitted::Stored(_)
        ));
        assert_eq!(admission.picture(source).events.len(), 3);
    }

    /// One record that can never be stored does not hold up its source: it is kept
    /// as a rejection, the rest is stored and the batch is acknowledged.
    #[tokio::test]
    async fn a_record_that_cannot_be_stored_is_rejected_alone() {
        let admission = ReferenceAdmission::new();
        let tenant = Uuid::now_v7();
        let source = admission.add_source(tenant, shapes::webhook()).unwrap();
        let mut batch = delivery(tenant, source, "d-1", &["ok-1", "", "ok-2"]);
        batch.records.push(Record::Event {
            key: "big".into(),
            subject: None,
            attention: true,
            payload: json!("x".repeat(MAX_RECORD_BYTES)),
        });
        batch.records.push(Record::State {
            key: "a-state".into(),
            revision: Revision::Ordered { value: 1 },
            present: true,
            attention: true,
            payload: Value::Null,
        });
        let answer = admission.admit(batch).await.unwrap();
        let Admitted::Stored(stored) = &answer else {
            panic!("{answer:?}");
        };
        assert_eq!(stored.changed, 2);
        assert_eq!(
            stored.rejected,
            [
                Rejected {
                    index: 1,
                    refusal: RecordRefusal::InvalidKey
                },
                Rejected {
                    index: 3,
                    refusal: RecordRefusal::PayloadTooLarge
                },
                Rejected {
                    index: 4,
                    refusal: RecordRefusal::WrongKind
                },
            ]
        );
        assert!(answer.durable());
        let picture = admission.picture(source);
        assert_eq!(picture.events.len(), 2);
        assert_eq!(picture.work_opened, 2, "a rejected record opens no work");
        assert_eq!(picture.rejected.len(), 3);
    }

    /// Two readers that both think they hold the source: the order of what is stored
    /// is decided by the lease and the checkpoint, never by a position.
    #[tokio::test]
    async fn a_reader_behind_the_checkpoint_stores_nothing_and_a_repeat_is_recognised() {
        let log = FakeLog::with(30);
        let admission = ReferenceAdmission::new();
        let tenant = Uuid::now_v7();
        let source = admission.add_source(tenant, shapes::kafka()).unwrap();
        let lease = admission.take_lease(source);
        let batch = |after: u64, from: usize, to: usize| Batch {
            contract: INTAKE_CONTRACT_VERSION,
            omitted: vec![],
            tenant,
            source,
            order: Order::Reader {
                generation: lease.generation,
                after,
            },
            scope: Scope::Changes,
            checkpoint: Some(Position(to.to_string())),
            gap: None,
            records: (from..to)
                .map(|n| event(format!("orders:0:{n}"), false))
                .collect(),
        };
        assert!(matches!(
            admission.admit(batch(0, 0, 10)).await.unwrap(),
            Admitted::Stored(Stored {
                sequence: Some(1),
                ..
            })
        ));
        // The same batch again, its answer having been lost.
        assert_eq!(
            admission.admit(batch(0, 0, 10)).await.unwrap(),
            Admitted::Duplicate
        );
        // Another batch that claims the same place: not stored, told where to go on.
        assert_eq!(
            admission.admit(batch(0, 0, 20)).await.unwrap(),
            Admitted::Behind {
                sequence: 1,
                position: Some(Position("10".into()))
            }
        );
        // A batch from the future is behind as well: it did not read the latest.
        assert!(matches!(
            admission.admit(batch(5, 10, 20)).await.unwrap(),
            Admitted::Behind { sequence: 1, .. }
        ));
        assert_eq!(admission.picture(source).events.len(), 10);
        // `turn` goes on from the stored checkpoint and ends with everything.
        drain(&mut log.connect(), &admission, &lease, 10).await;
        assert_eq!(admission.picture(source).events.len(), 30);
        assert_eq!(admission.picture(source).checkpoint.sequence, 3);
    }

    /// Whether a state says something new, for both kinds of revision. Every admission
    /// asks this one function, so a comparison between two of them does not see it.
    #[test]
    fn a_state_is_known_when_it_says_nothing_new() {
        let ordered = |value| Revision::Ordered { value };
        let opaque = |value: &str| Revision::Opaque {
            value: value.into(),
        };
        for (stored, new, known) in [
            ((ordered(2), true), (ordered(1), true), true),
            ((ordered(2), true), (ordered(1), false), true),
            ((ordered(2), true), (ordered(2), true), true),
            ((ordered(2), true), (ordered(2), false), true),
            ((ordered(2), false), (ordered(2), false), true),
            // Found gone, and there again at the revision it had.
            ((ordered(2), false), (ordered(2), true), false),
            ((ordered(2), true), (ordered(3), true), false),
            // A token has no order: the same one is known, any other is new.
            ((opaque("b"), true), (opaque("b"), true), true),
            ((opaque("b"), true), (opaque("a"), true), false),
            ((opaque("b"), true), (opaque("b"), false), false),
            ((opaque("b"), false), (opaque("b"), true), false),
        ] {
            assert_eq!(
                state_is_known((&stored.0, stored.1), (&new.0, new.1)),
                known,
                "{stored:?} {new:?}"
            );
        }
    }

    /// The limit counts characters, and holds for ids of every kind.
    #[test]
    fn an_id_has_a_length() {
        use crate::intake::{is_id, MAX_KEY_CHARS};
        assert!(is_id(&"é".repeat(MAX_KEY_CHARS)));
        assert!(!is_id(&"x".repeat(MAX_KEY_CHARS + 1)));
        assert!(!is_id(""));
    }

    /// A source that nobody was granted has generation 0, which is nobody's lease.
    #[tokio::test]
    async fn nobody_admits_before_the_first_lease() {
        let admission = ReferenceAdmission::new();
        let tenant = Uuid::now_v7();
        let source = admission.add_source(tenant, shapes::kafka()).unwrap();
        let nobody = Lease {
            tenant,
            source,
            generation: 0,
        };
        assert_eq!(admission.checkpoint(&nobody).await.unwrap(), Place::Lost);
        let batch = Batch {
            contract: INTAKE_CONTRACT_VERSION,
            omitted: vec![],
            tenant,
            source,
            order: Order::Reader {
                generation: 0,
                after: 0,
            },
            scope: Scope::Changes,
            checkpoint: Some(Position("1".into())),
            gap: None,
            records: vec![],
        };
        assert_eq!(
            admission.admit(batch).await.unwrap(),
            Admitted::Fenced { generation: 0 }
        );
        assert_eq!(admission.picture(source), Picture::default());
    }

    /// A batch in the form of a request gets the answer the batch itself gets, and its
    /// size is bounded whatever the source reported.
    #[tokio::test]
    async fn the_form_for_a_request_is_bounded_and_answered_alike() {
        let tenant = Uuid::now_v7();
        let huge = "é".repeat(300 * 1024);
        let deep = (0..126).fold(Value::Null, |inner, _| json!([inner]));
        let state = |key: &str, revision: &str, payload: Value| Record::State {
            key: key.into(),
            revision: Revision::Opaque {
                value: revision.into(),
            },
            present: true,
            attention: true,
            payload,
        };
        let batch = Batch {
            contract: INTAKE_CONTRACT_VERSION,
            tenant,
            source: Uuid::nil(),
            order: Order::Reader {
                generation: 1,
                after: 0,
            },
            scope: Scope::Changes,
            checkpoint: Some(Position("1".into())),
            gap: None,
            records: vec![
                state("fits", "1", json!({ "a": 1 })),
                state("large", "1", json!(huge)),
                state("deep", "1", deep),
                state(&huge, "1", Value::Null),
                state("revision", &huge, json!(huge)),
                state("null", "1", Value::Null),
            ],
            omitted: vec![],
        };
        let with = |change: &dyn Fn(&mut Batch)| {
            let mut batch = batch.clone();
            change(&mut batch);
            batch
        };
        let picture = |id: &str| Scope::Snapshot {
            id: id.into(),
            last: true,
        };
        let gap = |after: &str, reason: &str| {
            Some(Gap {
                after: Some(Position(after.into())),
                reason: reason.into(),
            })
        };
        // Exactly what a batch may store, and one record that stores nothing.
        let mut at_limit: Vec<Record> = (0..MAX_BATCH_BYTES / MAX_RECORD_BYTES)
            .map(|n| {
                state(
                    &format!("k{n}"),
                    "1",
                    json!("x".repeat(MAX_RECORD_BYTES - 2)),
                )
            })
            .collect();
        at_limit.push(state("large", "1", json!(huge)));
        let mut over_limit = at_limit.clone();
        over_limit.push(state("one more", "1", json!(1)));
        for (batch, stored) in [
            (batch.clone(), true),
            (with(&|b| b.records = at_limit.clone()), true),
            (with(&|b| b.records = over_limit.clone()), false),
            (with(&|b| b.scope = picture(&huge)), false),
            (
                with(&|b| b.checkpoint = Some(Position(huge.clone()))),
                false,
            ),
            (with(&|b| b.gap = gap(&huge, "gone")), false),
            (with(&|b| b.gap = gap("1", &huge)), false),
            (
                with(&|b| b.records = vec![state("a", "1", Value::Null); 1200]),
                false,
            ),
        ] {
            let sent = batch.clone().for_transport();
            let bytes = serde_json::to_vec(&sent).unwrap();
            assert!(bytes.len() < MAX_REQUEST_BYTES, "{}", bytes.len());
            // However many there were.
            assert!(sent.records.len() <= MAX_BATCH_RECORDS + 1);
            // It is read as it was sent, at whatever depth.
            let read = Batch::parse(&serde_json::from_slice(&bytes).unwrap()).unwrap();
            assert_eq!(read, sent);
            let mut answers = Vec::new();
            for batch in [batch, read] {
                let admission = ReferenceAdmission::new();
                let source = admission.add_source(tenant, shapes::kubernetes()).unwrap();
                admission.take_lease(source);
                let answer = admission.admit(Batch { source, ..batch }).await.unwrap();
                answers.push((answer, admission.picture(source)));
            }
            assert_eq!(answers[0], answers[1]);
            assert_eq!(matches!(answers[0].0, Admitted::Stored(_)), stored);
        }
        // What fits is sent as it is.
        let plain = with(&|b| b.records.truncate(1));
        assert_eq!(plain.clone().for_transport(), plain);
    }

    /// The payloads that were left out are places of records without one, in order.
    #[test]
    fn omitted_payloads_are_places_in_the_batch() {
        let tenant = Uuid::now_v7();
        let record = |payload: Value| Record::State {
            key: "a".into(),
            revision: Revision::Opaque { value: "1".into() },
            present: true,
            attention: false,
            payload,
        };
        let records = vec![record(Value::Null), record(json!(1)), record(Value::Null)];
        for (omitted, accepted) in [
            (vec![], true),
            (vec![0, 2], true),
            (vec![2, 0], false),
            (vec![0, 0], false),
            (vec![1], false),
            (vec![3], false),
        ] {
            let batch = Batch {
                contract: INTAKE_CONTRACT_VERSION,
                tenant,
                source: Uuid::nil(),
                order: Order::Reader {
                    generation: 1,
                    after: 0,
                },
                scope: Scope::Changes,
                checkpoint: None,
                gap: None,
                records: records.clone(),
                omitted: omitted.clone(),
            };
            let refusal = batch.refusal(tenant, &shapes::kubernetes());
            assert_eq!(refusal.is_none(), accepted, "{omitted:?}: {refusal:?}");
            if accepted {
                let refusals = batch.record_refusals(&shapes::kubernetes());
                for (place, refusal) in refusals.into_iter().enumerate() {
                    let left_out = omitted.contains(&place);
                    let expected = left_out.then_some(RecordRefusal::PayloadTooLarge);
                    assert_eq!(refusal, expected);
                }
            }
        }
    }

    /// The answers have a pinned wire form: a reader and an API of different releases
    /// must not read one answer as another.
    #[test]
    fn answers_have_a_wire_form() {
        let stored = Stored {
            sequence: Some(3),
            changed: 1,
            unchanged: 2,
            work_opened: 1,
            gone: 4,
            rejected: vec![Rejected {
                index: 1,
                refusal: RecordRefusal::PayloadTooLarge,
            }],
        };
        for (answer, wire) in [
            (
                Admitted::Stored(stored),
                json!({ "answer": "stored", "sequence": 3, "changed": 1, "unchanged": 2,
                    "workOpened": 1, "gone": 4,
                    "rejected": [{ "index": 1, "refusal": "payload_too_large" }] }),
            ),
            (Admitted::Duplicate, json!({ "answer": "duplicate" })),
            (Admitted::Paused, json!({ "answer": "paused" })),
            (
                Admitted::Fenced { generation: 4 },
                json!({ "answer": "fenced", "generation": 4 }),
            ),
            (
                Admitted::Behind {
                    sequence: 2,
                    position: Some(Position("a\u{0}".into())),
                },
                json!({ "answer": "behind", "sequence": 2, "position": "a\u{0}" }),
            ),
            (
                Admitted::Refused(BatchRefusal::UnknownSource),
                json!({ "answer": "refused", "reason": "unknown_source" }),
            ),
            (
                Admitted::Refused(BatchRefusal::NotDeclared { rule: "r".into() }),
                json!({ "answer": "refused", "reason": "not_declared", "detail": { "rule": "r" } }),
            ),
            (
                Admitted::Refused(BatchRefusal::Malformed("m".into())),
                json!({ "answer": "refused", "reason": "malformed", "detail": "m" }),
            ),
        ] {
            assert_eq!(serde_json::to_value(&answer).unwrap(), wire);
            assert_eq!(serde_json::from_value::<Admitted>(wire).unwrap(), answer);
        }
        for wire in [
            json!({}),
            json!({ "answer": "later" }),
            json!({ "answer": "stored" }),
        ] {
            assert!(serde_json::from_value::<Admitted>(wire).is_err());
        }
        let held = json!({ "lease": "held", "sequence": 0, "position": null });
        let place = Place::Held {
            sequence: 0,
            position: None,
        };
        assert_eq!(serde_json::to_value(&place).unwrap(), held);
        assert_eq!(serde_json::from_value::<Place>(held).unwrap(), place);
        let paused = json!({ "lease": "paused" });
        assert_eq!(serde_json::to_value(Place::Paused).unwrap(), paused);
        assert_eq!(
            serde_json::from_value::<Place>(paused).unwrap(),
            Place::Paused
        );
        let lost_field = json!({ "lease": "held", "sequence": 0 });
        assert!(serde_json::from_value::<Place>(lost_field).is_err());
    }
}
