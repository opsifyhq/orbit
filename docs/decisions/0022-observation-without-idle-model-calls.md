# 0022 — Observe continuously without calling a model while nothing happens

Status: accepted (#556), partly implemented, written on the maintainer's behalf. It records
the decisions that #568 (source contracts) and #743 (persistence) build on. The worker's
opt-in Deployment observer works this way
([ADR 0024](0024-intake-contract.md#kubernetes-namespace-reader)); push intake (#746) is
not built. The evidence below is a proof of concept in a test.

## Context

ORBIT starts an agent on demand, on a schedule, from a work source that is polled, or
in a fixed-interval runtime. A schedule and the interval runtime run a model whether
or not anything changed: a monitor that asks a model every 60 seconds makes 1,440 runs
a day to learn, most of the time, that nothing happened. The milestone (#734) needs
agents that react to a Kubernetes namespace or an inbound event, and stay silent, and
free, while the world is quiet.

Three ways to learn that something changed were compared:

- **Scheduled reads**: read the current state at an interval and compare.
- **Push intake**: the other system sends each change to an endpoint.
- **Resumable watch**: follow a stream of changes from a stored position, as the
  Kubernetes watch API offers with a resource version.

## Decision

1. **Observation is not execution.** A *source* turns changes outside ORBIT into rows
   in PostgreSQL. No harness and no model takes part. Only *work* that an observation
   opens can start an execution, through the paths that start executions today. So
   healthy idle monitoring makes zero model calls by construction, not by a prompt
   that says "do nothing".
2. **One admission path for all three modes.** How a source learns of a change is the
   adapter's business. What it hands over is the same: observations with a stable key
   and a version that grows, and optionally a position to resume from. Admission is
   one transaction:
   - the source's lease is checked by its generation (see 5);
   - the checkpoint moves forward, never back;
   - an observation is stored once per source and key, and replaced only by a newer
     version;
   - work is opened when a key is reported in a state that needs attention at a newer
     version than the stored one, and no work is open for that key (a unique partial
     index, as for queue items and source claims);
   - a delivery id, when the batch has one, is stored in the same transaction.

   Delivery to admission is at least once; admission is idempotent. A batch that is
   admitted again changes nothing and opens nothing.
3. **Prefer a resumable watch, keep a scheduled read behind every source, and treat
   push as lossy until reconciled.** The comparison below is why. A source says which
   modes it has; ORBIT does not pretend that a push-only source cannot lose a change.
4. **A gap is recorded, never hidden.** When a watch cannot resume from its position
   (the other side no longer has the changes), the source records the gap, reads the
   current state, and continues. What is true now is known again; what came and went
   in the gap is not, and the record says so. An operator can see it (#747).
5. **One reader per source, fenced.** A reader holds a lease with a generation that
   grows on every takeover. Every admission names the generation; a reader whose
   lease was taken is refused whole, including its delivery id, so nothing it held is
   half stored and the sender's retry is admitted by the new holder. This is the
   claim and lease pattern of triggers, queue items and workers, with the fencing
   token made explicit. [ADR 0024](0024-intake-contract.md) point 4 refines this for
   pushed deliveries, which have no reader and are not leased.
6. **A burst is bounded by subjects, not by events.** Observations coalesce on their
   key and work is at most one open item per key, so 10,000 changes of 50 resources
   open 50 items. Batches have a size limit and a reader that falls behind keeps its
   position. Filtering, correlation and backpressure before dispatch are #744.
7. **Where it runs.** A reader that needs a connection's credential or the reach of a
   worker's network (a Kubernetes watch, a connector poll) runs in the execution
   plane, as a worker role without a harness, and admits through the worker API:
   workers have no database access, and that stays so. Push intake, timers and
   internal ORBIT events are verified and recorded by `orbit-api`: that is
   bookkeeping, not an agent task, and no user code runs there.
8. **No new infrastructure.** PostgreSQL holds the checkpoint, the observations, the
   work and the gaps. The event bus may wake a reader or a dispatcher sooner (ADR
   0005); losing it loses nothing. No external workflow engine is adopted.

## Boundary with long-running agents (#88)

#88 continues as scoped: a harness instance that stays alive between turns, with its
lease, heartbeat, restart and failover. This ADR does not change or replace it.

| | Observation (this ADR) | Long-running instance (#88) |
|---|---|---|
| What stays alive | A reader of a source. No harness, no model | A harness process or session |
| What it costs while nothing happens | Source reads and a lease renewal | The instance's resources; model calls only if it is given a turn |
| What it produces | Observations, work, gaps | Turns of one agent |
| Required by the other | No | No |

- Observation never needs an instance: work it opens can start an ordinary on-demand
  execution.
- An instance is not a sensor. An agent must not be given turns to ask whether
  something changed; that is the idle model call this ADR removes. Work opened by a
  source may be delivered to a running instance as its next turn instead of starting
  a new execution; how is for #88 and #739 to settle.
- Both use a lease with a generation. They are separate leases on separate things.

## Evidence

`crates/orbit-store/tests/observation_poc.rs` runs one scripted world of 200 resources
through the three modes against real PostgreSQL, with the admission statement of
decision 2. It is a **model**:

- "A model call" is a row in the PoC's `work` table: the only thing a dispatcher would
  turn into an execution. No execution is started.
- The observed system is in memory. It keeps a bounded log of changes, as a Kubernetes
  API server keeps a window of resource versions, but it is not one.
- Time is counted in ticks of 30 seconds, not waited for.
- The PoC writes SQL directly. In the product, a worker's reader would call the
  worker API (decision 7).
- Its tables live in a schema of their own (`observation_poc`) that no migration
  creates. They are not a schema proposal; #743 designs the real one.

```text
ORBIT_TEST_DATABASE_URL=… cargo test -p orbit-store --test observation_poc -- --nocapture
```

One quiet hour, 200 healthy resources, a tick every 30 seconds:

| Mode | Source reads | Database writes | Work opened (model calls) |
|---|---:|---:|---:|
| Scheduled reads | 24,000 | 120 | 0 |
| Resumable watch | 0 | 120 | 0 |
| Push intake | 0 | 0 | 0 |

The watch's 120 writes are one statement per tick that confirms the lease and the
position; a product reader would renew its lease less often.

Four incidents, two of them over before the next tick, and the observer away while
two of them happen:

| Mode | Work opened | Wrong about the present at the end | Gaps recorded |
|---|---:|---:|---:|
| Scheduled reads | 2 | 0 | 0 |
| Resumable watch | 4 | 0 | 0 |
| Watch, the source keeps only 2 changes | 3 | 0 | 1 |
| Push intake, sender does not retry | 2 | 1 | 0 |

- A scheduled read never sees what begins and ends between two reads, and says
  nothing about it. It is never wrong about the present for longer than its interval.
- A watch sees every change, also the ones made while it was away, as long as the
  source still has them.
- When the source no longer has them, the watch records one gap, reads the present
  and finds what is still broken; the incident that came and went in the gap is lost,
  and the record shows where.
- Push with a sender that does not retry loses everything sent while the receiver was
  away, including a resource that is still broken, and leaves no trace. One scheduled
  read beside it repairs the state and opens the missing work.

Also asserted:

- **Replay**: the whole history admitted again and every delivery sent again change
  no observation and open no work.
- **Lease loss**: a reader stalls with a batch in hand, a second takes over from the
  stored position and admits the same changes; the first one's write is refused, the
  checkpoint does not go back, a stale state is not stored, and one incident has one
  work item. A delivery the stalled reader refused is admitted when it is sent again.
- **Burst**: 10,000 observations of 50 flapping resources in 20 batches take about
  40 ms on a laptop and leave 50 open work items and 200 observation rows; admitting
  the burst again changes nothing.

| | Scheduled reads | Push intake | Resumable watch |
|---|---|---|---|
| Cost while quiet | One full read per interval, for ever | None | An open stream; no reads |
| Delay | Up to the interval | Seconds | Seconds |
| Loses | What begins and ends between reads | What is sent while the receiver is away, unless the sender retries | Nothing while the source keeps its history; otherwise a recorded gap |
| Knows that it lost something | No | No | Yes |
| Needs from the other system | A list call | A sender, a shared secret, retries | A change stream with positions |
| Operational weight | Lowest | An inbound endpoint and its authentication | A long-lived connection, resume and re-list logic |

## Not shown, and not decided here

- A real Kubernetes API server, bookmarks, and the size of its history: #745.
- Real time, many replicas racing for one lease, and readers on workers behind the
  worker API: #743.
- When work closes and reopens, and what the open item is. The PoC never closes
  work, which is why 200 flaps of a resource leave one item. The contracts of work
  are #737 and #739.
- Retention of observations and gaps, and what an operator may replay: #747. Replay
  through a source must never repeat an external write; a source only reads.
- The contract a source adapter implements, and which sources ship first: #568.
  Kubernetes and authenticated inbound events are in this milestone; Kafka, RabbitMQ
  and Exchange are not.
- Programmable sensors, agent-requested waits, budgets and the wake-driven runtime of
  the original proposal in #556 stay proposals for a later review.

## Consequences

- A source has a visible state of its own (position, lease holder, last gap) that is
  separate from any execution, so "is it watching?" has an answer when nothing runs.
- Every source needs a stable key and a version or position from the other system.
  One that has neither can only be read on a schedule and compared.
- A push-only integration is documented as able to lose changes until it has a
  reconciling read.
- The interval runtime and schedules stay as they are. Using them to poll with a
  model remains possible and remains the expensive way.
