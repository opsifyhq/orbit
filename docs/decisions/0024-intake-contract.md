# 0024 — One intake contract for watches, polls, queues and webhooks

Status: accepted (#568). Builds on [ADR 0022](0022-observation-without-idle-model-calls.md),
which decided that observation is not execution and that every source ends in one
idempotent admission. This record is the contract of that path.

## Context

ADR 0022 left open "the contract a source adapter implements". Its proof of concept
knew one kind of record: the state of a resource, with a version that is an integer.
The sources of #734 and of the original proposal in #568 do not all fit that:

- A Kafka record or a webhook delivery is something that **happened once**. A
  thousand of them are a thousand things; coalescing them on a key loses work.
- A Kubernetes `resourceVersion`, an EWS `ChangeKey` and an EWS `SyncState` are
  **tokens**. The platform cannot tell an older one from a newer one, so "replaced
  only by a newer version" and "the checkpoint moves forward" cannot be computed by
  comparing them.
- A queue with manual acknowledgement has **no position** at all.

Two names were taken. A *work source* is a team queue's code host
(`WorkSourceDefinition`), and `SourceRef` in a work contract says what started a
piece of work. This contract is called **intake**.

## Decision

`orbit_contracts::intake`, version 1. A descriptor or a batch of any other version
is refused as that version, before anything else is read.

1. **Two kinds of record, declared by the source.**
   - A **state** is one row per key and is replaced by a later one. At most one
     piece of work is open per key.
   - An **event** is one row per key and is never replaced. A key that is handed
     over again changes nothing.

   A source has one kind. A record of the other kind is rejected.
2. **Revisions are ordered or opaque, and the contract does not pretend otherwise.**
   An ordered revision is a number: an older state never replaces a newer one, in
   whatever order they arrive. An opaque revision only says "the same": the order of
   two states is the order in which one fenced reader hands them over. So a source
   of **pushed states needs ordered revisions**; nobody orders what senders push.
3. **A position is opaque. Order comes from the lease and a counter.** A reader's
   batch names the lease generation and the sequence number of the checkpoint it
   read from. Admission stores the batch only when that is still the latest
   checkpoint, and counts one up. A batch from a reader that was behind stores
   nothing and is told the latest checkpoint. This is what "moves forward, never
   back" means in ADR 0022, without comparing positions.
4. **A delivery is not leased.** What a sender pushes is received by any API
   replica. It is identified by the sender's delivery id, stored once, and not
   ordered among other deliveries. This refines point 5 of ADR 0022, where every
   admission named a generation: a generation orders readers, and deliveries have
   no reader.
5. **Acknowledge only what admission stored.** `turn` is the one sequence every
   reader keeps: read from the stored checkpoint, hand the batch over, acknowledge.
   The proof an adapter needs to acknowledge (`Durable`) can only be made there,
   after admission answered "stored" or "stored before". Fenced, behind, refused and
   unavailable acknowledge nothing. A failed acknowledgement is not an error of
   intake: the records come again and are known.
6. **A whole batch is refused for faults of configuration; one record is rejected
   alone.** Another organization, an undeclared mode or a later version refuse the
   batch, and nothing of it is stored or acknowledged. A record with an invalid key,
   the wrong kind or a payload over the limit is kept as a rejection while the rest
   is stored and the batch is acknowledged, so one record that can never be stored
   does not stop its source for ever.
7. **A picture of the present comes in parts.** A read of everything is a snapshot
   with an id. Keys that no part named are gone, but only once the last part is
   stored. A picture that stops half-way removes nothing and is drawn again, under
   a new id. A key that anything else reported while the picture was drawn (a
   delivery, a change) is not removed, and neither is a key whose record was
   rejected: the thing was named, so it exists. Only a source that declares a
   scheduled read may hand over a picture.
8. **A gap is part of the batch that follows it.** When the other side cannot resume
   from the stored position, the reader reads the present and the batch carries the
   gap. It is stored with the first part, so it is on record even if the read never
   finishes.
9. **A source declares what it cannot do.** Modes, kind of record, revisions,
   positions, redelivery, acknowledgement and whether it notices loss are fields of
   its descriptor, checked for contradictions. `loses_while_away` and `reconciles`
   are derived from them, not from the source's name.
10. **Records are untrusted and carry no secret.** Every batch names its
    organization and is refused for a source of another. Keys, opaque revisions,
    subjects, positions, the reason of a gap, payloads and batches have size limits. Records refuse unknown fields. A payload is data
    for a later step, never an instruction.

**What is promised: at-least-once intake and idempotent admission.** Nothing is
promised about effects outside ORBIT. An execution that a record leads to can still
write twice; that is governed by the delivery contracts (ADR 0020) and work
contracts (ADR 0023).

## Storage in PostgreSQL

`orbit_store::intake` is the admission of this contract on PostgreSQL (#743, migrations
`0119`, `0120` and `0125`). Workers reach it through the worker API, below. No reader uses it yet
and no page shows it.

Note, 2026-12-26: the worker's Deployment observer is the first reader. The incidents it
finds are shown under **Start work → Check namespace access → Review incident reports of
watched Deployments**.

- **One transaction that locks the source's row first.** A takeover, another reader and
  a delivery wait for it or come before it. The lease check, the records, the openings,
  the rejections, the gap, the delivery id and the checkpoint are stored together or not
  at all.
- **The lease is fenced, not timed.** Every grant, and giving a lease back, moves the
  generation. A lease that lapsed and was granted to nobody else is still its holder's:
  its batches are admitted and it can renew. Only the next grant ends it. A generation
  that nobody holds admits nothing.
- **An opening is not work.** A record that needs attention opens a row in
  `intake_openings`, at most one open row per key. It starts nothing and is not in the
  work ledger ([ADR 0026](0026-work-ledger.md)): #744 decides between the two what is
  skipped, grouped or routed. The occurrence is a count per key and not the revision,
  because a thing that a picture found gone may come back at the revision it had.
- **What a source sent is kept as it came.** Payloads, positions, revisions and subjects
  are `json` and not `jsonb`, which refuses text that is valid JSON (an escaped NUL). A
  record that the contract accepts and the database does not would stop its source for
  ever.
- **An id has no control characters.** This was so for keys and holds for delivery and
  snapshot ids as well: such a batch is refused.
- **A new lease does not end a picture in progress.** A reader whose lease was granted
  again goes on with its parts, and ending the picture would call the earlier ones gone.
  So a reader that starts over must use a new id, as rule 7 says: under the old id, what
  the stopped attempt named still counts as seen.
- **A failure of storage says only that.** The reader or the sender is told to try
  again; the database's words go to the log.

| Table | Holds |
|---|---|
| `intake_sources` | The descriptor, the lease, the checkpoint and the picture in progress |
| `intake_records` | One row per key |
| `intake_openings` | Occurrences of a key that needed attention, open or closed |
| `intake_deliveries` | The ids of deliveries that were admitted |
| `intake_gaps` | What could not be resumed from, and why |
| `intake_rejections` | Records that could not be stored, and why |

Nothing is removed from these tables except with the organization. Retention is #747.

## Over the worker API

A reader runs in the execution plane and has no database access (ADR 0022, decision 7).
It holds a source and hands over batches with five calls under `/api/v1/worker/intake/`:
`sources/{id}/lease`, `renew`, `release`, `checkpoint`, and `batches`.

- **A source is read by the workers of one profile.** A source without a profile, and a
  token without one, read nothing. A deleted profile closes its sources. To every other
  token the source does not exist.
- **The lease belongs to the token it was granted to.** A generation is a small number
  and the worker names itself, so neither proves who asks. Admission compares the
  token under the lock that stores the batch.
- **A worker hands over no deliveries.** They need no lease, so nothing would tie one
  to a reader. Deliveries are received by the API itself (#746).
- **Every answer of admission is a 200 with the answer in its body.** Any other status,
  and a body this build cannot read, says nothing about the batch: the reader tries
  again and acknowledges nothing. So an API replica of an earlier release, which
  answers 404, loses nothing.
- **A batch the contract allows arrives.** The route takes 16 MiB whatever the
  installation's limit for other requests is, and text with a NUL as it came. A proxy in
  front of the API can still refuse a large batch: workers should reach the API
  directly, or the proxy must allow that size.
- **A record that is far too large is still rejected alone.** Its payload is left out
  of the request and its place is named in `omitted`; what is over another limit is cut
  to just over it. Admission answers the short form as it answers the whole batch.
- **A payload nests at most 100 levels.** A deeper one is rejected like one that is too
  large: parsers stop at a depth, and one record must not make its batch unreadable.

There is no call to register a source. That comes with the first reader (#745).

Note, 2026-12-26: `POST /api/v1/responsibilities/{id}/observe-deployment` registers a source
for one Deployment. It is the only call that registers a source.

## What an operator changes

`orbit_store::intake_control` (#743). No route and no page reaches it yet. Every change
needs a reason and is one transaction with its audit entry, under the lock that
admission takes: a batch is stored before the change or is answered by it.

- **A pause stops a source where it is.** The lease, the fence and the position stay, so
  the same reader goes on from the same place. A paused source is an answer of its own
  and not a refusal. A reader is told before it reads, so it takes nothing from the
  other side that could not be stored, and again when it hands over. What was stored
  before the pause is still answered as stored.
- **A delivery to a paused source is asked for again.** It is not stored. A sender that
  gives up before the source goes on loses it, and one that never retries loses it at
  once.
- **A configuration has a version.** A change names the version it was made for, and a
  source that changed since then is a conflict. The version comes with the lease.
- **A changed source fences its reader and keeps its place.** Starting over is asked for
  by name and stored as a gap with the operator's reason. Like a reader's gap it counts
  for the batch that comes next, so no incident is resolved across it. A descriptor
  without positions for a source that has one is refused unless it starts over.
- **Another kind, kind of record or kind of revision is another source.** The stored keys
  and revisions would mean something else.
- **A worker's token can be replaced.** The new one waits until the old lease lapses and
  goes on from the same place. The old one stores nothing after that.
- **How far behind a source is, is told in time.** Positions cannot be compared, so there
  is no number of records. There is the last batch or delivery stored, and the last time
  a reader said on renewing that it had read everything. The second tells a quiet source
  from one that cannot be read: in both cases the lease is renewed.

Versions can be mixed while an installation is upgraded:

- A reader of an earlier build does not know the answer "paused" and tries again.
- An API replica of 0.43.0 or 0.44.0 does not know pauses. The database refuses a
  reader's batch to a paused source and the reader tries again. It does not refuse a
  delivery; no route takes one yet.
- A newer worker gets no lease from such a replica and cannot tell it that it is caught
  up: the one answers without a version, the other refuses the field. It tries again and
  stores nothing in between, so the API is upgraded before the workers.

## Compatibility requirements

Each row is a descriptor in `intake::testing::shapes`, checked in as a fixture and
validated by a test. "Fake" names the fake other side that passes
`assert_source_contract`. No client library for any of them is in the workspace.

| Source | Records | Key | Revision | Position | Told it is safe by | Notices loss | Fake | Adapter |
|---|---|---|---|---|---|---|---|---|
| Kubernetes list and watch | state | group, kind, namespace, name (or UID) | `resourceVersion`, opaque | `resourceVersion` of the collection | nothing | yes: `410 Gone`, then list | `FakeResources` | #745 |
| Inbound webhook | event | the sender's delivery id | none | none | the answer to the request | no | delivery tests | #746 |
| Scheduled issue read (today's team queue poll) | state | provider, repository, number | time of last update, ordered; two changes within one tick of that clock are one, and the second is not stored | none | nothing | no; the next read is the present | `FakeIssues` | not migrated |
| Kafka | event | `topic:partition:offset` | none | offsets per partition | committing offsets after admission | yes: offset out of range | `FakeLog` | deferred |
| RabbitMQ | event | `message_id` | none | none | acknowledging each message | no | `FakeQueue` | deferred |
| Exchange `SyncFolderItems` | state | `ItemId` | `ChangeKey`, opaque | `SyncState` | nothing | yes: invalid `SyncState` | shape of `FakeResources` | deferred |

Requirements an adapter must meet that the table does not show:

- **Kafka.** Auto-commit off. One reader per source means one consumer per source;
  a consumer group that rebalances partitions between several is not covered by
  one lease and needs a source per partition or a later version of this contract.
  Per-partition ordering of executions is #744.
- **RabbitMQ.** Manual acknowledgement and a bounded prefetch no larger than a
  batch. A publisher that sets no `message_id` gives the adapter no stable key: a
  hash of the body would drop a second, identical message, so such a queue is
  refused instead of guessed at. Dead-lettering stays with ORBIT's work, not the
  broker.
- **Exchange.** The body and attachments are not in the payload; an agent fetches
  them through the connector. Exchange Online needs a Microsoft Graph adapter of
  the same shape.
- **Webhook.** The signature is verified before admission. A sender that never
  retries (`webhook.once`) is the one shape that loses silently, and its
  descriptor says so.

## What existing scaffolding this uses

ADR 0022 listed parts of the code that are present and inert.

| Name | Used by this contract |
|---|---|
| `TriggerSpec::Webhook`, `TriggerSpec::Event` | No. They say that an agent wants to be started; intake says what was observed. #746 decides whether a webhook trigger becomes a source. |
| `processed_events` table | No. It is keyed by an event id alone, without a source or an organization. Deliveries are stored per source by #743. |
| `ConnectorManifest.webhooks` | No. It stays a capability flag. A descriptor is per source, not per connector. |

## Evidence

Controlled tests. No network and no real system.

In memory:

- `ReferenceAdmission` is the meaning of "admitted" as code.
- `assert_source_contract` runs a reader through: an undisturbed read; every second
  acknowledgement lost; a stop before admission; a stop between admission and the
  acknowledgement; storage down; a lease taken before the read and between read and
  batch; a reader behind the checkpoint. After each, what is stored must equal the
  undisturbed read. Four fakes pass it at two batch sizes.
- 50 resources that change 1,000 times are 50 rows and 50 pieces of work. 1,000 log
  records and 1,000 queue messages, redelivered, are 1,000 rows each.
- 54 fixtures under `crates/orbit-contracts/tests/fixtures/intake-v1`: 7 and 10
  accepted, 20 and 17 refused, each for a stated reason.
- Each of these rules was broken on purpose and a test failed: events
  deduplicated, the lease checked, the organization checked, a partial picture
  removing nothing, a finished picture sparing what was rejected or reported in
  between, a removed key returning at its old revision, no picture from a source
  that is not read on a schedule, an older ordered state not replacing a newer
  one, and no acknowledgement after fenced, behind or refused. One rule-break was not caught and is not a rule: a queue
  reader that goes on past messages it has not acknowledged stores the same.

Against PostgreSQL (`crates/orbit-store/tests/intake.rs`):

- `assert_source_contract_with` runs the suite above with the database in place of the
  reference.
- 900 batches from a fixed seed, for five kinds of source, go to both: the same answer
  to each and the same content after each. They include takeovers, repeats, batches from
  the wrong place, pictures in parts, deliveries while one is drawn, payloads over the
  limit and text with a NUL.
- Two connection pools hand over for one place at the same moment: one batch is stored.
  A batch that meets a takeover in progress waits and is fenced. A failure in the last
  statement leaves nothing, and the same batch is stored afterwards.

Over HTTP, against two API replicas on one database, in turn
(`services/worker/src/intake.rs`):

- The suite and the comparison above.
- The replicas are handed a batch for one place at the same moment: one is stored.
- A batch over 5 MiB arrives, and a record of 20 MiB is rejected alone.
- Tokens of another profile, another organization or no profile, a namesake with its
  own token, and a disabled profile store nothing.
- A pause and another configuration, in the suite and drawn at random in the comparison.
- An answer that is none (404, 413, 502, an empty body, an unknown answer) is tried again.

The PoC of ADR 0022 (`observation_poc.rs`) stays as the evidence for that decision. Its
tables are not these.

## Not decided here

- Quarantine, bounded retries, operator replay, and the routes for pausing and changing
  a source: #743.
- The scope of a source and the credential it is read with: #745. A source row has
  neither yet. The Kubernetes reader binds its position to its scope, so another scope
  is another source.
- When work closes and what it is (#739). The reference admission closes work only
  when a test says so.
- Filters, correlation, rate limits and ordering per subject: #744.
- Retention and replay: #747.
- Several consumers for one source.
- The original proposal's `orbit-source` service, `WorkSource` resource, task
  templates and dead-letter handling. They stay in #568 as future scope.

## Incident history

For Kubernetes state sources, a new attention opening has one incident
identifier, scoped to the tenant, source, resource key and occurrence. Its
first transition commits with admission. Retrying admission or observing the
same open condition does not start another investigation. Silent, healthy,
deleted or inaccessible observations never close an incident on their own.

A transition supplies the expected incident version and current source
sequence. The store serializes with admission and rejects a stale decision.
The calling service remains responsible for operator authorization. Resolution
requires an explicit decision after observation and a present resource without
attention. Source gaps and missing resources require further investigation.
A new occurrence gets its own timeline. Recording mitigation grants no write
permission and no transition implies a notification was delivered.

## Consequences

- An adapter is two functions, `read` and `acknowledge`, and a descriptor. It cannot
  acknowledge early by mistake.
- A source whose other side has only tokens depends on its lease for order. Losing
  the fencing would let an old state replace a new one, so the lease check and the
  write are one transaction.
- Batches of one source are admitted one after the other, deliveries included. Sources
  do not wait for each other.
- The worker's opt-in Deployment observer, on the Kubernetes namespace reader below, is the
  one source read through this contract. Inbound events (#746) are not built.

## Kubernetes namespace reader

One source binds one approved connection, namespace, resource kind and selector.
Start a new source when those inputs change. The reader pages through one list
snapshot and watches from its opaque resource version. A partial list cannot
establish deletion. Expiration records a gap before a new snapshot. Transport
or authorization failure preserves the last durable position. Only metadata,
selected status and event reason codes are admitted. No free-form event message,
pod spec, log or credential is needed. A warning marks the observed event for
attention. Further routing requires separate admission and policy.

A read-back derives the object UID from the response. A namespace-only reader
cannot generally read the system namespace UID used by the existing cluster
identity contract. It leaves cluster identity unverified and completion uncertain.
Do not grant extra privileges to satisfy this evidence check.
