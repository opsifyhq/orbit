# Harness Adapter Contract

Rust source of truth: `crates/orbit-contracts/src/harness.rs`.
Adapters: `crates/orbit-harness/src/{mock,opencode,pi,claude_code,planned}.rs`, registered in
`HarnessRegistry::builtin()` (`registry.rs`).

## Boundaries

- `orbit-api` never runs an adapter. It reads the descriptors and lets an adapter validate
  its settings (`validate_config`), persists intent and publishes events.
- `orbit-worker` resolves an adapter from the registry and executes it.
- Adapters may spawn subprocesses or containers, but receive no database handle.
- Adapters communicate progress only through the supplied event channel; they never
  write to `execution_events` directly.

### Operational report evidence

Planned: these are contract types with tests. No part of ORBIT makes such a report yet.

A report plan freezes the required source identities, audience, freshness,
template and half-open UTC period. Daily boundaries use local midnights.
An ambiguous or missing midnight requires an explicit period. The renderer
accepts only scoped counts and references and checks artifact visibility.
Its report is a version 1 artifact. Resolve evidence references with current
permissions. Do not send without current audience and destination access.
Storage, sending, uncertain acceptance, confirmed rejection and acceptance
are distinct. Reconcile a lost response before any retry.

Read-only incident correlation joins authorized facts on connection,
namespace, pod UID, revision and time. A pair of new distinct warning
artifacts in one window can produce a report. A caller supplies the durable
set already handled. Conflicting or unavailable observations reduce confidence.
A recommendation grants no mutation authority.

## Trait

```rust
#[async_trait]
pub trait HarnessAdapter: Send + Sync {
    fn kind(&self) -> HarnessKind;
    fn descriptor(&self) -> HarnessDescriptor;
    fn capabilities(&self) -> HarnessCapabilities; // default: descriptor().capabilities

    // Returns all problems at once instead of failing on the first.
    async fn validate_config(&self, config: &HarnessConfig) -> ValidationReport;
    async fn health(&self, config: &HarnessConfig) -> Result<HarnessHealth, HarnessError>;

    async fn execute(&self, request: ExecutionRequest) -> Result<ExecutionOutcome, HarnessError>;

    // Default implementation returns `Unsupported`. See "Long-running instances".
    async fn start_instance(&self, request: InstanceRequest) -> Result<Box<dyn HarnessInstance>, HarnessError>;
}
```

The platform's continuous mode starts one execution after another (see `AgentRuntime` in
the domain model). A worker can deliver those executions as turns to one long-running
instance, but only when it is switched on and only for the mock harness and OpenCode
today; see "Long-running instances".

`execute` is a long-running future. Cancellation and timeouts are delivered through
`ExecutionRequest::cancel: CancellationToken` and `ResourceLimits::timeout_seconds`;
adapters must terminate child processes/containers on cancellation.

The timeout covers **active** time only. While the platform waits for a person to decide
on an approval it pauses `ExecutionRequest::pause` (`PauseClock`); adapters enforce their
timeout with `request.pause.deadline(timeout)` instead of a plain sleep, so a slow
approver never turns into a timed-out execution.

The control plane also enforces the timeout as a backstop. Its reaper counts from
`running_started_at` (the moment the worker reports `running`, not dispatch), adds the
time spent waiting for approvals and a grace period, and then marks a still-`running`
execution `timed_out`. See the reaper section of the events page.

## Capabilities

Advertised per adapter and surfaced to the UI (`GET /api/v1/harnesses`):

| Capability | Meaning |
|---|---|
| `supports_sessions` | harness can hold conversation/session state |
| `supports_resume` | a prior session can be continued |
| `supports_streaming` | incremental log/tool events are emitted |
| `supports_cancel` | an in-flight execution can be cancelled |
| `supports_instances` | the adapter implements `start_instance` |
| `supports_tool_events` | tool/connector invocations are reported |
| `supports_usage_reporting` | token/CPU usage is reported after consumption. No adapter enforces a total output token budget across model calls. Agent definitions with `resources.maxOutputTokens` must fail validation and preflight until the field is removed. |
| `execution_modes` | `[on_demand]`, `[long_running]` or both. Long-running is offered only together with `supports_instances`; check with `HarnessCapabilities::supports_mode` / `require_mode`, never by reading one field. These read the descriptor: a planned harness can describe a mode it cannot run yet, so selection also checks `implementation_status` |
| `max_timeout_seconds` | the longest timeout the harness is meant for. Shown on the **Harnesses** page, not enforced |
| `harness_managed_providers` | harness owns provider inventory/auth |
| `supports_platform_providers` | harness can use a provider configured in ORBIT |
| `max_memory_mb` | the most memory the harness is meant for. Shown on the **Harnesses** page, not enforced |

## Long-running instances

Contract for a harness process or session that stays alive between executions (#88).
The mock adapter and OpenCode implement it (see "OpenCode instances"). Pi and Claude Code
refuse `start_instance` and keep running one harness per execution. The worker hosts instances
only when `ORBIT_WORKER_INSTANCES=true`; see "How the worker owns an instance" below.

`start_instance(InstanceRequest)` returns an owned `HarnessInstance`:

```rust
#[async_trait]
pub trait HarnessInstance: Send + Sync {
    fn instance_id(&self) -> Uuid;
    fn agent_version_id(&self) -> Uuid;
    async fn status(&self) -> InstanceStatus;
    async fn run_turn(&self, turn: TurnRequest) -> Result<ExecutionOutcome, HarnessError>;
    async fn stop(&self, grace: Duration) -> InstanceStatus;
}
```

What is fixed when the instance starts and what arrives with each turn:

| Instance (`InstanceRequest`) | Turn (`TurnRequest`) |
|---|---|
| agent version, instructions | execution id |
| model and its leased credential, subagent models | input: task, payload, provenance |
| grants and autonomy | timeout for this turn |
| `harness_config`, including the tool bridge (`orbitMcp`) | turn event channel |
| environment (`extra_env`) | cancellation of this turn |
| workspace, session to resume | `PauseClock` |
| channel for instance lifecycle events | |

A harness reads the left column once, at start. A new agent version, a rotated credential
or changed grants therefore mean stopping the instance and starting another.

The tool bridge is instance-scoped, while the broker's token, approvals and credential
leases are execution-scoped. The owner of an instance must attribute every tool call
to the turn in progress and refuse calls made while no turn is running.

Rules. `orbit_harness::testing::assert_instance_contract` checks the ones marked ✓ for
any adapter; the others are the adapter's own tests to prove (a dead harness and a
dropped handle are covered for the in-memory test instance and for OpenCode).

- ✓ One turn at a time. An overlapping `run_turn` fails with a retryable `Unavailable` and
  does not disturb the running turn.
- ✓ A turn for another agent version is refused with `InvalidConfig`
  (`TurnRequest::ensure_matches`).
- ✓ A turn never ends the instance: success, failure, timeout and cancellation are
  outcomes, after which the instance takes the next turn (checked for success and
  cancellation).
- A dead harness is visible: `status` reports `failed` and `run_turn` fails with a
  retryable `Unavailable`. The instance does not restart itself. Restart, backoff, idle
  timeout and maximum lifetime belong to the owner.
- ✓ `stop(grace)` is bounded and idempotent; it ends a turn in progress and keeps the
  session reference in the returned status.
- Dropping the handle must not leave child processes or containers behind.
- ✓ Resume is a new instance started with the previous `session_ref`.

`InstanceState`: `starting`, `idle`, `busy`, `degraded`, `stopping`, `stopped`, `failed`.
`idle` and `degraded` accept a turn; `stopped` and `failed` are terminal.

### How the worker owns an instance

Off by default. With `ORBIT_WORKER_INSTANCES=true`, a long-lived worker using the
`process` driver keeps one instance per continuous runtime and runs each of that
runtime's executions on it as a turn. Everything else runs on demand, as before:
single-execution workers, the `docker` driver, a harness whose adapter is not `available`
or does not offer `long_running`, an agent with `repo.checkout` (a checkout expects an
empty workspace), and runs beyond `ORBIT_INSTANCE_MAX` instances.

- **Which runs.** Only executions the runtime tick created: provenance `source: "runtime"`
  with the runtime id as `subject`. The API sets provenance itself, so a caller cannot
  steer a run onto an instance.
- **Started inside a claimed execution.** The instance starts with the first turn, so its
  model credential, events and broker belong to a real run. The control plane does not
  know the instance exists; the execution is reported exactly as an on-demand one.
- **Tool calls belong to a turn.** The harness is configured once with a loopback endpoint
  and token that live as long as the instance. For each turn the worker starts the usual
  execution-scoped broker and binds it to that endpoint; `GET /tools`, `POST /tools/call`
  and `POST /policy` are forwarded to it, and between turns every call is refused (409).
  Approvals, grants, policy and credential leases are therefore those of the turn's
  execution.
- **Replacement.** The worker stops the instance and starts another, resuming the session,
  when anything fixed at start has changed (agent version, instructions, model, grants,
  autonomy, harness settings, environment), when the instance is `stopped` or `failed`,
  when a turn was abandoned on it, when the run expects another session, or when it is
  older than `ORBIT_INSTANCE_MAX_LIFETIME_SECONDS`.
- **Workspace.** `<workspace root>/instances/<runtime id>`, kept between turns and removed
  with the instance.
- **Stopping.** After `ORBIT_INSTANCE_IDLE_SECONDS` without a turn, at worker shutdown,
  and when the worker no longer holds the runtime's instance lease (below). Retry and
  backoff after a failed turn stay in the control plane's runtime loop.
- **Asking again.** A run that finds its worker's lease gone stops the old instance and
  asks for the lease once more. It is granted when the lease is free, which is what an
  operator's Restart leaves behind: the same run then gets a new instance. It is refused
  when the runtime stopped or another worker holds the lease, and the run goes on
  demand.

### The instance lease

One worker at a time hosts a runtime's instance. The lease lives on the runtime row in
PostgreSQL; the messages are in `orbit_contracts` (`InstanceLeaseGrant`,
`InstanceLeaseRenewal`, `InstanceLeaseStatus`, `InstanceLeaseRelease`) and travel over
the worker API (`POST /api/v1/worker/runtimes/{id}/instance/{lease,renew,release}`).

- **Holder.** The worker id together with the worker token that authenticated the
  request. A profile-bound worker can only ask for runtimes of agents its profile covers;
  a runtime of another organization does not exist for it (`404`).
- **Grant.** `lease` succeeds when nobody holds the lease, when the holder's lease lapsed,
  or when the same holder asks again (a restarted worker has lost its instance). It is
  refused with `409` when another worker holds it or the runtime is not `running`; the
  worker then runs the execution on demand, as it does for every other reason an
  instance is not used.
- **Fencing token.** Every grant increases the runtime's `fence` by one, and it is never
  reset. `renew` and `release` only act for the current holder with the current fence.
  A worker that was paused or partitioned past its lease, after which another grant
  followed, is told `held: false` and cannot disturb the new holder's lease.
- **Renewal.** The lease lasts `INSTANCE_LEASE_SECONDS` (90). The worker renews it at
  least every 30 seconds, reporting the instance's state, and once more before every
  turn. `held: false` (also `403`, `404` and `409`) is final for that grant: the worker
  stops the instance and removes its workspace, once no run is on it. That is also how a stopped or deleted
  runtime's instance ends, within one renewal interval instead of at the idle timeout.
- **Control plane unreachable.** The worker keeps the instance while the lease it was
  last granted is still valid by its own clock, and stops it once that time has passed,
  because another worker may hold the lease by then.
- **Release.** After stopping an instance (idle, shutdown, lease lost) the worker gives
  the lease back, so another worker need not wait for it to lapse.
- **A run in progress.** Losing the lease never takes an instance away from a run that
  is setting up or in a turn on it: the worker starts no further run on the instance
  and stops it at the first renewal pass after the run has left it. Pressing Stop on a
  runtime cancels its execution, so the instance follows shortly after.
- **What the token does not cover.** Tool calls and execution reports do not carry the
  fence, so a turn that outlives its lease is not rejected by the control plane. It
  stays exclusive through the execution claim: another worker's instance only starts
  with the runtime's next execution, which the control plane creates after this one
  ended.
- **Visibility.** `GET /api/v1/agents/{id}/runtime` returns `instance`
  (`workerId`, `state`, `since`, `leaseUntil`) while a worker holds a valid lease on a
  running runtime; the agent page shows it. The fence and the token are not exposed.
- **Restart.** `POST /api/v1/agents/{id}/runtime/restart` takes the lease from its
  holder (the holder columns are cleared; the fence is kept, because it only grows with
  a grant). The holder is told `held: false` at its next renewal, or before its next
  turn, and stops its instance. Nothing is sent to the worker: a restart reaches it
  within one renewal interval (30 seconds), or with the runtime's next execution. See
  [AgentRuntime](domain-model.md#agentruntime) for what else a restart does.

  What a restart costs: it frees the lease while the holder's instance is still alive.
  Until that worker's next renewal, another worker can be granted the runtime and start
  a second instance, so for up to 30 seconds two instances of one runtime can exist. Two
  turns cannot run at once: a turn belongs to an execution, the runtime has one
  execution at a time, and one worker claims it. The earlier holder runs no further
  turn, because it renews before every turn.

### Failover

Tested with two workers against the real control plane (the API in-process over
PostgreSQL, each worker with its own token and the lease client a deployed worker uses)
and the mock harness: `a_runtimes_instance_fails_over_between_two_workers` and
`restarting_a_runtime_replaces_its_instance_on_the_worker` in
`services/worker/src/instances.rs`.

- While one worker holds the instance, another is refused and runs on demand.
- A worker that shuts down gives the lease back; another is granted at once.
- A worker that vanishes keeps the lease until it lapses (90 seconds). Then another
  takes over with a higher fence. When the first returns, it is fenced off: it stops
  its instance and removes its workspace, and its release changes nothing.
- A restarted worker (same id and token, instance lost with the process) is granted its
  own runtime again, and what is left of its earlier grant is fenced off.

What failover does not promise: the session. The new holder starts its instance with
the previous `session_ref`, and whether that continues the conversation depends on
where the harness keeps its sessions. OpenCode keeps them under the worker's `HOME`, so
a worker with another home starts a new session and says so (see "OpenCode
instances"). An execution that was running on the lost worker is not moved or run
again. The control plane fails it with `worker_lost` once the worker's heartbeat is 90
seconds old, as it does for any run of a lost worker. The runtime creates no execution
before that, and then counts the run as a failure: the next execution follows after the
backoff and goes to whichever worker claims it.

Both tests drive the workers' instance supervisors directly (the routing of a run and
its turn). They show the lease and the instances. The chain from a dead worker to the
runtime's next execution on another worker (reaper, runtime loop, claim) is covered by
each part's own tests and has not been run end to end.

Not done yet (#88):

- A rotated model credential reaches the instance only when it is replaced.
- Sessions do not move between workers (see "Failover").
- Failover and restart are tested with the mock harness. With OpenCode, starting an
  instance for a session that is not there is tested; a takeover between two workers
  running OpenCode is not.
- Pi has no instance adapter. Forwarding a turn's tool calls through a real harness is
  tested for OpenCode only.
- Skills are written into the workspace before every run. An instance's harness is
  configured when it starts, so skills that change between two turns of one instance
  (a run's own skills, an edited skill) are not known to reach the running harness, and
  a removed skill's files stay in the workspace until the instance is replaced. Not
  tested.

### What the pinned harnesses offer

Read from the pinned versions in the worker images, offline and without running a model.
This shows the rules above are achievable; it is not adapter evidence. An adapter still
needs a compliance test with a turn in progress before it may advertise the mode.
OpenCode has one (next section); the Pi column is still only this reading.

| | OpenCode 2.3.0 | Pi 1.5.2 |
|---|---|---|
| Stays alive | `opencode serve` (HTTP server; CLI clients attach with `--server`) | `pi --mode rpc` (JSONL on stdin/stdout) |
| Start a turn | `POST /api/session/{id}/prompt` admits the input and schedules the agent loop | `prompt` command; the response means accepted, not finished |
| End of a turn | `POST /api/experimental/session/{id}/wait` | session events; `get_state` reports `isStreaming` |
| Cancel one turn | `POST /api/session/{id}/interrupt`; returns `interrupted: false` when idle and the server keeps serving (exercised idle only) | `abort` waits until the session is idle (from the RPC command reference bundled with the Pi package; not exercised) |
| Events | `GET /api/event`, volatile: a slow or disconnected consumer misses events | session events on stdout |

Points an adapter must handle:

- OpenCode's event stream may drop events, so a turn's result and usage have to be read
  back from the session, not assembled from the stream alone.
- OpenCode labels this HTTP surface experimental; pin and re-test on every version bump.
- Pi's `abort` continues queued messages. Send `clear_queue` first so a cancelled turn
  cannot run on.
- OpenCode's server requires a password it generates at start; it is a credential and must
  not reach logs or events.

An instance lives in the worker process that started it. A single-execution worker (a
Kubernetes Job, or a container of the `docker` execution driver) exits after one
execution and cannot host one.

### The step outcome tool with a real OpenCode

`opencode_reports_a_step_outcome_through_this_broker_with_a_real_model`
(`services/worker/src/broker.rs`, ignored by default because it spends model
credits) runs the OpenCode CLI with a real model against the worker's broker: the
harness lists `report_outcome` over the MCP bridge, the model calls it, and the broker
sends one report with a label the step declares, and an audit row.

| | |
|---|---|
| OpenCode | 2.4.2, `opencode run --standalone`, macOS arm64 |
| Models | `opencode-go/deepseek-v4.1-flash`, `opencode-go/glm-5.3-flash`, `opencode-go/claude-haiku-5-5`: one run each, each reported `fail` for a change that fails review |
| Real | harness, model, MCP bridge (`orbit-worker mcp-broker`), broker |
| Stand-in | the control plane (it records what the broker sends) |

`opencode_hands_on_typed_data_through_this_broker_with_a_real_model` is the same run
for a step that hands on data (ADR 0027). The step declares a schema with a string
enum, a list of strings and a nested object; the tool's input carries it over the MCP
bridge, and the report arrives with an object of that shape.

| | |
|---|---|
| OpenCode | 2.4.2, `opencode run --standalone`, macOS arm64 |
| Models | the same three, one run each: each sent `verdict`, `findings` (2 to 4 entries) and the nested `change` on the first call, with no call refused by the broker |
| Real | harness, model, MCP bridge, broker (which checks the data) |
| Stand-in | the control plane |

`opencode_reads_and_stores_artifacts_through_this_broker_with_a_real_model` is a run
for a step that was handed an artifact and declares one (ADR 0029). Which deployment is
short of replicas is only in the handed artifact.

| | |
|---|---|
| OpenCode | 2.4.2, `opencode run --standalone`, macOS arm64 |
| Model | `opencode-go/claude-haiku-5-5`, one run: it called `read_artifact`, then `store_artifact` once with a valid `finding_set` that names the one deployment; no call was refused by the broker |
| Real | harness, model, MCP bridge, broker (which checks the content) |
| Stand-in | the control plane: the check of who may read, the store and the routing are tested in `orbit-api` without a harness |

None of these tests shows a whole team run settling with a real harness; that
path is tested with the API and a scripted worker. Pi and Claude Code have not been run
against the tool. The other OpenCode tests in this document were run with 2.3.0.

```bash
cargo build -p orbit-worker
ORBIT_OPENCODE_E2E=1 ORBIT_OPENCODE_TEST_MODEL=<provider/model> \
ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker \
cargo test -p orbit-worker opencode_reports_a_step_outcome -- --ignored --nocapture
# with typed data:
ORBIT_OPENCODE_E2E=1 ORBIT_OPENCODE_TEST_MODEL=<provider/model> \
ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker \
cargo test -p orbit-worker opencode_hands_on_typed_data -- --ignored --nocapture
# reading and storing artifacts:
ORBIT_OPENCODE_E2E=1 ORBIT_OPENCODE_TEST_MODEL=<provider/model> \
ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker \
cargo test -p orbit-worker opencode_reads_and_stores_artifacts -- --ignored --nocapture
```

### OpenCode instances

`crates/orbit-harness/src/opencode_instance.rs` keeps one `opencode serve` process and one
session per instance. Tested against OpenCode **2.3.0** with a scripted model and the
real tool bridge: `crates/orbit-harness/tests/opencode_instance.rs` (the instance
contract and the cases below) and `opencode_turns_reach_the_broker_of_their_own_execution`
in `services/worker/src/instances.rs` (the supervisor and its router). Both are
`#[ignore]`d without the CLI, and the harness suite refuses any other version than the
one in `versions.json`; a CI step installs that release by checksum (Linux x64) and runs
them.
The first run was on Linux arm64 with the binary of the worker image. No real-model run
has been made on an instance.

```bash
cargo build -p orbit-worker
ORBIT_OPENCODE_SERVE_E2E=1 ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker \
  cargo test -p orbit-harness --test opencode_instance -- --ignored
```

How it works, and what the tests found on this version:

- **Start.** `opencode serve --hostname 127.0.0.1 --port 0` in the instance workspace,
  in its own process group, with the environment of an on-demand run. The workspace is
  prepared exactly as for `opencode run` (instructions, tool permissions, the ORBIT MCP
  bridge, the policy plugin, the provider). The instance waits up to 30 seconds for the
  address and fails with a retryable `Unavailable` otherwise. It then asks the server
  whether the policy plugin is in effect and does not open a session without it; the
  same is asked before every turn (see "Tool policy layer").
- **The server's password** is generated by OpenCode and read from its output. The
  instance removes `OPENCODE_SERVER_PASSWORD` from the environment: a password set from
  outside is visible to the agent's shell tool, a generated one is not (tested). It is
  kept in memory only and is cut from the output the instance quotes in errors.
- **Session.** One session per instance. `session_ref` is reused only when OpenCode
  still has that session and it belongs to this workspace; otherwise the instance starts
  a new session and says so in its status message. Sessions are stored under the
  worker's `HOME` (`~/.local/share/opencode`), not in the workspace, so a session
  survives a replaced instance on the same worker and is lost with the worker's home.
- **A turn** is `POST /api/session/{id}/prompt`, then waiting until the session is idle.
  The result (answer, failure reason, token usage) is read back from the session's
  messages, not assembled from the event stream; the stream only feeds the timeline
  (text, tool calls) and may drop events. Usage is the growth of the session's token
  counters since the previous turn, subagents included.
- **Subagents run in the background.** OpenCode's `subagent` tool returns at once: the
  parent answers and goes idle while the child works, and runs again when the child
  reports. The instance therefore ends a turn only when the session and every
  descendant are idle, every child has reported to its parent, and nothing is waiting
  in the session's inbox. The answer is what the agent said after the last report.
- **Cancel and timeout** interrupt the session and every descendant until all of them
  stay idle (an interrupted child wakes its parent once more). Both are outcomes; the
  instance then takes the next turn. If the session does not become quiet within three
  seconds, the instance stops the server and reports `failed`.
- **Nobody answers prompts.** A permission request (`ask` in the tool permissions) is
  answered by the instance: allowed once when the harness setting `autoApprove` is on,
  otherwise refused with a message the model sees, and noted on the timeline. OpenCode's
  `question` tool is switched off for an instance; a question that appears anyway is
  dismissed.
- **Tool bridge.** OpenCode lists the ORBIT MCP server's tools once, with the first
  prompt, and calls them through its `execute` tool. The worker binds the turn's broker
  before the turn starts, so the listing succeeds; a listing that failed (a turn without
  a broker) is retried at the next turn (tested). Tested through the worker's router:
  two turns of one instance reach two different brokers, and the policy plugin's
  `/policy` call reaches the broker of the turn that is running. As on demand, the
  plugin is asked for OpenCode's own tools, also when code run by `execute` calls them,
  and for a `fetch` made by that code (see "Tool policy layer").
- **A replaced instance reuses the workspace.** ORBIT's own keys in `opencode.json`
  (`permission`, `tools`, `mcp`, `provider`, `websearch`) are written afresh at every
  start, and the ORBIT section of `AGENTS.md` is replaced, not appended.
- **End.** `stop` interrupts a running turn, sends SIGTERM to the process group and
  SIGKILL after the grace period. A server that dies makes the instance `failed` and
  the running turn a retryable `Unavailable` (tested by killing it). Dropping the handle
  kills the process group (tested). The tool bridge and OpenCode's shell daemon start
  their own process groups; on 2.3.0 they end with the server (checked by hand on
  Linux, not in the suite).

Not used by an instance: the harness settings `extraArgs` and `standalone` (they belong
to `opencode run`) and `debugLogs`. The model must be given as `provider/model`, as
`opencode run` requires too.

Not tested on an instance: a harness-managed provider (the suite uses a platform model;
the login imported at worker start lives in the same home the server reads), a real
model, and several instances on one worker, which share that home and OpenCode's
database as concurrent on-demand runs already do. This HTTP surface is
labelled experimental by OpenCode: re-run the suite on every version bump. A session's
subagent sessions are followed up to 200 per parent; a runtime whose session collects
more than that has not been tried.

## Streaming events

`HarnessEvent` is a struct: `{ kind, level, message, data }`. `kind` is a
`HarnessEventKind`: `Started` (carries the session reference), `Status`, `Log`,
`ToolCall`, `OutputDelta`, `Usage` or `Error`. Variant-specific values such as tool
input and output or token counts travel in `data`.

Events are forwarded by the worker to `execution_events` (with a monotonic `seq`) and to
`orbit.execution.updated` for subscribers. Adapters should emit events incrementally,
not only at completion.

The worker retries an event post on a transport error, 5xx, 408 or 429, and sends the same
`eventId` (a UUID) with every attempt of one event. When the API already stored an event
with that id for the execution, it returns the stored row and does not add or publish it
again, so a post whose response was lost is not recorded twice. Workers that send no
`eventId` keep the old behaviour: every post appends.

## Version skew between API and workers

Workers decode the context the API sends with strict types (`deny_unknown_fields` on the
agent spec). A field added to a type workers decode breaks every older worker that
receives it, so the API leaves out fields the execution plane never reads (for example the
schedule trigger's `task`, see `omit_fields_workers_ignore` in
`crates/orbit-api/src/handlers/worker_api.rs`). A worker that fails to decode a claim
leaves the execution `dispatched` while its heartbeat stays fresh. The API's background
reaper ends such runs: `failed` with error code `worker_did_not_start` after 10 minutes
without activity (claim, event or cancel request), or `cancelled` 60 seconds after an
unanswered cancel request (`reap_unstarted_executions` in `crates/orbit-store/src/workers.rs`).
A worker that reports `running` for an execution that has already ended gets `409 Conflict`
and must not start the harness.

### Execution liveness

A worker process has a per-process `bootId` (UUID v7) and `startedAt` timestamp in addition
to its routing `workerId`. Every claim includes both, and every worker heartbeat includes
them and the ids of all active executions. For each listed execution the API refreshes
`last_execution_heartbeat_at` and extends `execution_lease_until` by 90 seconds (`EXECUTION_LEASE_SECONDS` in
`crates/orbit-api/src/background.rs`; not configurable), which is several heartbeat
intervals. A missing field is treated as an older worker: its runs stay
on worker-level heartbeat liveness only, so mixed-version rolling upgrades are safe.

When a heartbeat arrives with a newer `bootId`, executions still active under the previous
boot are failed with `worker_lost` and are not resumed: their side effects are unknown.
"Newer" compares `startedAt` (or, without it, the UUID v7 timestamps): during a rolling
update the terminating pod keeps heartbeating under the same `workerId`, and its older boot
neither fails the new pod's executions nor replaces the recorded boot. Renewing a lease is
not activity: a `dispatched` run the worker keeps listing but never starts is still ended
as `worker_did_not_start` by the unstarted rule (`docs/architecture/events.md`).
When the worker's own heartbeat stays fresh but an execution stops appearing in
`activeExecutionIds` past its lease, the API fails it with `harness_unresponsive` after the
same 90-second grace period. In both cases team steps, runs and queue items become terminal
without an automatic retry. Workers never derive permissions from these fields.

### Runtime termination

A worker killed by its runtime cannot report anything itself, so the launcher reports the
cause instead. `GET /launches/{id}` returns a `termination` object
(`orbit_contracts::WorkerTermination`) alongside the human-readable `error`:

| Field | Meaning |
|---|---|
| `reason` | `worker_oom`, `worker_evicted`, `worker_exited`, `worker_lost` or `worker_did_not_start` |
| `workerName` | pod name (Kubernetes) or container name (Docker) |
| `restartCount` | container restart count, when the runtime reports it |
| `terminatedAt` | RFC 3339 finish time reported by the runtime |
| `exitCode` | container exit code |
| `detail` | short driver reason (`OOMKilled`, `Evicted`, `NodeLost`, ...) |

OOM is only claimed when the kubelet says `reason: OOMKilled` or Docker sets
`State.OOMKilled`; exit code 137 alone is SIGKILL. The object carries no env, command lines
or logs.

When the API sees a `failed` launch with a termination, it fails every execution still in
flight on that worker (`dispatched`, `running`, `awaiting_approval`) with the reason as
`error.code`, appends an `error` execution event, writes an audit entry
(`worker.oom_killed`, `worker.evicted`, `worker.exited`, `execution.worker_lost`) and ends
the team step, run and queue item without an automatic rerun: side effects may already have
happened, so a person decides whether to run it again. `worker_did_not_start` (an image pull
or container config error before the container ever ran) is the exception: it fails only the
executions still `dispatched` to that worker, marked `retryable: true`, audits
`worker.did_not_start`, and leaves the team poller's normal queue retry in place.

## Inputs

`ExecutionRequest` carries:

- `execution_id`, `agent_id`, `agent_version_id`, `agent_name`
- trusted `instructions` (system prompt) — kept separate from untrusted user/event content
- `input`: task text, structured payload, and provenance (`source`, `trusted: false`).
  The run prompt puts the task under "Run instruction" and the payload under "Input data
  (untrusted)"; when the payload is empty (null, `{}`, `[]` or blank text) the input block
  is left out and the prompt says the run instruction is the whole task
- `model`: an optional `ResolvedModel` (harness-managed selection or a platform endpoint
  with a leased credential, never serialized into logs); `subagent_models` holds the
  resolved models of native subagents
- `grants`: platform-approved connector capabilities (`connection_id`, `capability`,
  `effect`)
- `autonomy`: 1–4 with platform-enforced semantics
- `resources`: timeout, memory, CPU, max output tokens, max concurrent executions
- `harness_config`: adapter-owned JSON. The worker adds the tool bridge to it as
  `orbitMcp`: the command of the MCP bridge (`orbit-worker mcp-broker`) and its
  environment, `ORBIT_BROKER_URL` and `ORBIT_BROKER_TOKEN`, the loopback address and the
  execution-scoped token of the run's tool broker. A harness with an MCP client starts
  the command. An in-process adapter reads the two values with
  `orbit_contracts::ToolBridge::from_harness_config` and calls the broker's HTTP directly
  (`GET /tools`, `POST /tools/call`, bearer token). On agent create/update the API calls
  `validate_config` on the adapter for each configured `spec.harnessConfig.<kind>` (and
  for the deprecated `spec.harness.config` of older versions), and refuses the settings
  only the platform may set (`binary`, `extraArgs`, `orbitMcp`, `serverUrl`;
  `orbit_contracts::PLATFORM_ONLY_HARNESS_SETTINGS`). The worker also removes them from
  agent specs saved before that check. Pi `skills` paths must stay inside the workspace
- `extra_env`: environment variables resolved by the control plane (for example
  environment mappings used by skill scripts); never serialized and never logged
- `session`: session reference to resume, if any. Pi stores sessions under
  `<workspace-parent>/.pi-sessions/<agent-id>`, outside the per-execution workspace, so the
  run cleanup does not delete a session a continuous runtime needs. A configured
  `sessionDir` remains workspace-confined for agent-authored paths.
- Pi platform models: the adapter sets `PI_OFFLINE=1`, `PI_SKIP_VERSION_CHECK=1` and
  `PI_TELEMETRY=0` after the operator's environment. It defines one provider
  (`orbit-platform`) with one model, including the provider's context and output limits.
  That model wins over one named in the agent's Pi settings. The endpoint and credential
  are passed through the environment. In Pi 1.5.2, run against a scripted endpoint on a
  network with no route out, only the endpoint and ORBIT's broker were asked for (#708,
  `docs/development/disconnected-kubernetes.md#harness-and-inference`). This is not a
  real-model run.
- `task` size: the API rejects a task over 96 KiB before creating the execution. The
  OpenCode and Pi adapters pass the prompt through argv, with a hard prompt limit of
  100 KiB. The input payload (a previous workflow step's answer, memory, connector
  context) gets the room the task and headings leave: when it does not fit, its largest
  strings are shortened in the middle, keeping their start and end, with a
  `… [N bytes truncated to fit the prompt limit] …` marker, and the run emits a `warn`
  log. The run starts instead of failing with `invalid_config`.
- Result text: OpenCode's `output.text` is the assistant text after the last tool call.
  The adapter keeps at most 200,000 bytes of assistant text and drops the oldest first,
  so the final answer and a workflow step's `OUTCOME:` line are always kept; a result
  whose own start was dropped begins with `… [earlier assistant text truncated]`, and the
  run emits a `warn` log.
- `workspace`: per-execution scratch directory contract (`WorkspaceSpec`)
- `events`, `cancel`, `pause` (the `PauseClock` described above)

## Error model

`HarnessError { kind, message, retryable, details }` where `kind ∈ {invalid_config,
unauthorized, unavailable, unsupported, timeout, cancelled, execution_failed, protocol,
internal}`. The worker runs the adapter once. Any error ends the execution (`cancelled`
and `timeout` as `cancelled` and `timed_out`, every other kind as `failed`), and
`retryable` is reported in the execution's `error` as a hint; nothing retries on it
automatically.

## Placement and worker targets

Agents may set `spec.harness.placement`:

| Value | Claimed by |
|---|---|
| `auto` | any worker supporting the harness |
| `local` | a worker running natively on the host (`ORBIT_WORKER_TARGET=local`) |
| `docker` | a Docker/Compose worker or the local container dispatcher (`docker`) |
| `kubernetes` | workers deployed by the Helm chart (`kubernetes`) |

Placement is a routing constraint, not an isolation guarantee. Isolation depends on the
worker's execution driver (process vs per-execution container/Job). Workers report target
and harnesses in `worker_heartbeats`; `GET /api/v1/workers` exposes them.

## Isolation requirements

Production adapters must run in a container/Job with: non-root user, read-only root
filesystem where possible, CPU/memory limits, `no_new_privileges`, a per-execution
writable workspace, outbound network restriction (target state; the per-agent `network` policy is not yet enforced, use a Kubernetes NetworkPolicy), secret injection via env or tmpfs
files, and forced teardown on timeout/cancel.

## Implementation status

`ImplementationStatus` has three values: `available` (implemented and exercised by
contract tests and a real-harness test), `scaffolded` (contract implemented, not yet
certified against the real harness) and `planned` (descriptor only). No adapter is
currently `scaffolded`.

- `mock` — `available`; used for local development, the demo and contract tests. It
  calls no model. With `"script": "notes"` in its config it calls tools: it reads the
  tool bridge from `harness_config.orbitMcp.environment` (`orbit_contracts::ToolBridge`)
  and speaks the broker's loopback HTTP itself, because it runs in the worker process and
  has no MCP client. The script asks `GET /tools`, calls `mock_notes_list`, proposes one
  note from what it read and calls `mock_notes_create` once. It reports what the broker
  answered: written, rejected, expired or refused. It never decides and never retries a
  refused write. Without a bridge the scripted run fails and says so. Tested in
  `crates/orbit-harness/tests/mock_script.rs` (against a stand-in broker) and
  `services/worker/src/demo_e2e.rs` (the seeded demo against the real control plane,
  broker and approval).
- `opencode` — **available**, tested against OpenCode **v2.3.0**:
  - `opencode run --standalone --format json` in a per-execution workspace; with the
    tool bridge, OpenCode is started once before it (`opencode debug agents
    --standalone`) to see that the policy plugin loads, and the run is not started
    without it (see "Tool policy layer")
  - trusted instructions written to `AGENTS.md`; untrusted input passed in the prompt
  - NDJSON text/tool/usage/error events mapped to ORBIT harness events
  - session IDs captured; `--session` used for resume; cancel and timeout SIGTERM then SIGKILL the whole process group, and any exit SIGKILLs leftovers (shared supervisor in `crates/orbit-harness/src/process.rs`); an `error` event with no later answer fails the run even when the CLI exits 0; worker-written files never follow workspace symlinks
  - `PWD` and the working directory are pinned to the per-execution workspace
  - harness-managed providers via `opencode auth export` imported from a mounted Secret;
    ORBIT never passes raw provider keys in CLI arguments
  - **platform providers supported**: ORBIT-resolved OpenAI-compatible endpoints (vLLM,
    Ollama, gateways) are written into `opencode.json` with their base URL, headers and
    leased credential (`supports_platform_providers=true`)
  - GitHub tools (read and approval-gated write) verified end-to-end through the MCP
    tool broker
  - contract + real-harness test: `crates/orbit-harness/tests/opencode_e2e.rs`
    (`ORBIT_OPENCODE_E2E=1`, ignored by default to avoid model spend)
  - **long-running instances** (`supports_instances=true`, `long_running` mode):
    `opencode serve` with one session per instance, tested with a scripted model in
    `crates/orbit-harness/tests/opencode_instance.rs`; see "OpenCode instances"
- `pi` — **available**, tested against Pi **1.5.2**:
  - `pi --print --mode json`, session capture/resume, JSON event mapping,
    cancellation/timeout and trusted `--append-system-prompt`
  - platform-enforced read-only tool allowlist at autonomy L1/L2: `read,grep,find,ls,codemode`,
    plus `mcp__orbit__*` when the broker bridge is configured (see "Autonomy baseline" below)
  - **platform providers supported**: endpoint and leased credential injected as
    `OPENAI_API_KEY` / `OPENAI_BASE_URL`, with `--provider orbit-platform` when a platform model
    is selected (`supports_platform_providers=true`)
  - writes the execution-scoped `.pi/mcp.json` broker bridge and accepts `--skill` paths
  - ships as its own worker image (`deploy/docker/worker-pi.Dockerfile`)
- `claude_code` — tested against the real Claude Code CLI **2.1.337**, with a scripted
  model for the policy paths and with a real model (see "Tested" below):
  - headless `claude -p --output-format stream-json`, session capture/resume, bounded
    prompt, cancellation/timeout through the shared supervisor;
  - **nothing the run depends on is read from the workspace**, which is untrusted. The
    adapter passes everything on the command line and tells the CLI to read no settings
    file and no other MCP configuration:
    - `--settings <json>`: the `PreToolUse` policy hook for every tool
      (`orbit-worker claude-hook`), with `disableAllHooks: false`;
    - `--setting-sources ""`: no user, project or local settings file;
    - `--strict-mcp-config --mcp-config <json>`: the execution's ORBIT broker bridge
      and nothing else. The bridge's URL and token stay in the CLI's environment; the
      configuration names them (`${ORBIT_BROKER_TOKEN}`), so the token is neither on
      the command line nor in a workspace file;
    - `--append-system-prompt <text>`: the agent's instructions and constraints, with
      `--system-prompt-snapshot off` so that a resumed run gets the instructions of that
      run;
    - `--permission-prompts none`: nobody can answer a prompt in a worker, so what the
      hook does not allow is refused;
    - the prompt comes last, after `--`, so it is text even when it looks like a flag.

    The adapter writes no `CLAUDE.md`, `.claude/settings.json` or `.mcp.json` and leaves
    the workspace's own files alone. Why, on Claude Code 2.1.337: a workspace
    `.claude/settings.local.json` with `disableAllHooks: true` switches off a hook that
    comes from a settings file; a workspace `.mcp.json` has its commands started; a
    workspace hook (for example `SessionStart`) runs its command; and a workspace
    `CLAUDE.md` does not reach the model in a headless run, so instructions written
    there were never sent;
  - **ORBIT decides every tool call.** The hook asks the worker broker `/policy`, which
    applies autonomy, approval mode, tool policies and durable approvals. An allow runs
    the tool without a prompt; a deny blocks it whatever the permission mode or allow
    rules say; a call that needs approval waits in the hook until a person decides (the
    broker then answers 200 for an approved call and 403 for a rejected or expired one).
    A subagent's calls go through the same hook, and so do ORBIT's own tools
    (`mcp__orbit__<tool>`, which Claude Code loads through its `ToolSearch` tool);
  - **permission modes.** `bypassPermissions` is refused. Claude Code's own mode never
    approves a call:

    | `permissionMode` | Claude Code runs in | What it means in ORBIT |
    |---|---|---|
    | `default` | `default` | The policy hook decides every call |
    | `plan` | `plan` | As `default`, and Claude Code also refuses every write itself, even one ORBIT allows |
    | `acceptEdits`, `auto`, `dontAsk` | `default` | Nothing more than `default`: set the autonomy level and approval mode instead. A log event says so |

    What the modes stand for is the agent's autonomy: levels 1 and 2 behave like `plan`
    (reads run, writes and commands are denied, nothing to approve); level 3 like
    `default`, where the prompt is a durable ORBIT approval; level 4 with approval mode
    `auto` is ORBIT's own "auto": it is evaluated by the broker, not by Claude's
    server-side classifier, so it works without Anthropic's service and is audited. In
    that mode a tool ORBIT knows by name (`Write`, `Edit`, `NotebookEdit`, `Bash`,
    `WebFetch`, `WebSearch`, `Monitor`) runs without asking. A tool it does not know (in
    2.1.337 for example `Workflow`, `CronCreate`, `SendMessage`, or one a newer CLI adds)
    is a write and still needs an approval, until an allow
    [tool policy](../guide/tool-policies.md) names it (a rule without a tool name does
    not count). Below level 4 an allow rule changes
    nothing. This applies to Claude Code runs only; OpenCode and Pi keep the behaviour
    they were verified with. The reason `acceptEdits` and `auto` are not passed on to the
    CLI: with a hook that gives no answer, 2.1.337 lets an edit run in `acceptEdits`, and
    `auto` asks the classifier;
  - **the hook fails closed.** Claude Code blocks a tool on a `deny` decision or on hook
    exit code 2; any other failing exit, a hook that cannot start and a hook cancelled
    at its timeout are non-blocking errors, after which the call continues under the
    permission mode (Claude Code hooks reference; reproduced on 2.1.337). So the hook
    answers `deny` for everything that is not a go from the broker (a denial, a rejected
    or expired approval, an error status, an unreadable answer) and exits with 2 when it
    cannot decide at all (broker unreachable, missing broker URL or token, unreadable or
    unfinished hook input). For what the hook process cannot answer itself, its entry
    sets `onFailure: "block"`. Claude Code honours that from 2.1.295. The adapter
    refuses a CLI older than 2.1.337 (`unavailable`): the command line it passes was
    checked on that version only. The hook waits for an approval as long
    as the broker does; its `timeout` (seconds) is the approval budget
    (`ORBIT_MAX_APPROVAL_WAIT_SECONDS`) plus five minutes, so the broker's answer comes
    first;
  - the worker profile's `allowWebSearch` / `allowWebFetch` apply: a web tool that is
    off is passed as `--disallowedTools` and does not exist for the run or its
    subagents;
  - `extraArgs` (a platform-only setting) accepts only `--effort`, `--fallback-model`,
    `--betas`, `--autocompact`, `--tools`, `--disallowedTools`,
    `--disable-slash-commands` and `--exclude-dynamic-system-prompt-sections`. Any other
    flag could change where settings, hooks, MCP servers or permissions come from
    (`--bare` skips hooks);
  - the CLI is started with `DISABLE_AUTOUPDATER=1`: the tested version is the installed
    one;
  - a session lives under the worker's home (`~/.claude/projects`). A run that resumes a
    session this worker does not have fails with Claude Code's own reason ("No
    conversation found with session ID …");
  - ships as `deploy/docker/worker-claude.Dockerfile` with Claude Code **2.1.337**
    (pinned as `claudeCode` in `versions.json`);
  - **Tested** against Claude Code 2.1.337 (macOS arm64 locally; a CI step runs the
    scripted-model tests on Linux x64 with the version from `versions.json`). The real CLI, the real
    `orbit-worker claude-hook` and the real `orbit-worker mcp-broker` run; the model is a
    scripted stand-in (`orbit_harness::testing::anthropic`), so the tests need no
    credentials and decide exactly which tool the CLI is asked to run:
    - `crates/orbit-harness/tests/claude_code_cli.rs`: an allowed tool runs and the run
      reports tool events, usage and a session, and resumes it with new instructions; a
      denied tool does not run under any permission mode or allow rule; a tool waits for
      its approval and follows the decision; an unreachable broker blocks; hostile
      workspace files (settings, hooks, `.mcp.json`) are not used; an ORBIT tool goes
      through the bridge and the hook; a subagent's call is checked; `plan` refuses a
      write ORBIT allows; web tools follow the worker profile; a run without
      credentials says what to configure; and what the adapter assumes about hook
      failures still holds for the CLI;
    - `services/worker/src/broker.rs` (`claude_code_obeys_this_broker_at_every_autonomy_level`):
      the same CLI against the worker's real `/policy` at levels 1 to 4, with approvals
      that are granted, rejected and expired, and with a tool ORBIT does not know, with
      and without an allow rule;
    - `services/worker/tests/claude_hook.rs`: the hook binary against a stand-in broker.

    - `crates/orbit-harness/tests/claude_code_e2e.rs`, against a real model (Claude
      Code 2.1.337 on macOS arm64, signed in with the CLI's own login): a run answers,
      streams output, reports usage and a session, and a second run resumes it; a `Bash`
      call the policy denies does not run and a `Write` call it allows does, in one run.
      These need credentials and spend model usage, so they are not part of CI;
  - reported input tokens include cached input (`cache_creation_input_tokens` and
    `cache_read_input_tokens`): Claude Code caches almost all of its input, and without
    them a run reports a handful of tokens. Pi names a total next to the parts, and what
    is not output counts as input there too. OpenCode counts cached input and reasoning
    next to `input` and `output`; ORBIT adds them;
  - credentials: Claude Code uses its own. In a worker that is an
    [environment mapping](../guide/worker-profiles.md) in the worker profile that sets
    `ANTHROPIC_API_KEY` (an Anthropic API key) or `CLAUDE_CODE_OAUTH_TOKEN` (from
    `claude setup-token`) from a stored secret; only variables set that way reach the
    CLI, not the worker's own environment. A login in the worker's home also works, but
    the launcher mounts no auth secret for Claude Code. A run without credentials fails
    with that advice. The real-model run used a login; a key from the environment was
    exercised with the scripted model only. Platform providers are not supported
    (`supports_platform_providers: false`).
- `generic` — `planned`: registered as a descriptor only (`planned.rs`) and fails closed.

## Process supervision, workspace and environment

The OpenCode, Pi and Claude Code adapters share the same supervisor, so their behaviour cannot drift.

- **Process supervision** (`process.rs`). OpenCode, Pi and Claude Code all start in their own process group.
  On cancel or timeout the supervisor sends SIGTERM to the whole group, waits 3 seconds
  and then sends SIGKILL. When a run ends for any reason it also SIGKILLs everything left
  in the group, so tool children or an MCP bridge cannot outlive the execution. After
  stdout closes the harness gets 10 seconds to exit, and stderr is captured with a
  16 KB bound. Both adapters treat an `error` event with no later answer as a failed run
  even when the CLI exits with code 0.
- **Workspace confinement** (`paths.rs`). `workspaceSubdir` and `sessionDir` must be
  relative paths without `..` and must resolve, symlinks included, inside the execution
  workspace. Files the worker writes into the workspace (instructions, `opencode.json`,
  skills, policy hooks) never follow a symlink: a symlinked parent directory is refused,
  a symlink at the file path is unlinked and replaced, and the file is opened with
  `O_NOFOLLOW`. A cloned repository can ship symlinks, so this prevents it from
  redirecting those writes elsewhere on the host.
- **Repository harness files** (`services/worker/src/harness_files.rs`). After checkout and
  before ORBIT writes its own files, the worker removes what a harness would load as code
  from the workspace root, every checked-out repository and, when OpenCode starts in a
  `workspaceSubdir`, that directory and its parents: `.opencode/` plugins, tools,
  agents, modes, `package.json` and `node_modules`, `.opencode/opencode.json(c)`,
  `opencode.jsonc`, and `.pi/extensions`, `.pi/settings.json` and `.pi/mcp.json`. A
  symlinked `.opencode` or `.pi` is unlinked. From a repository `opencode.json` only
  `$schema`, `instructions`, `permission`, `tools`, `share`, `autoupdate` and `snapshot`
  are kept (`plugin`, `agent`, `formatter`, `lsp`, `provider`, `mcp` and others are
  dropped). Skills, commands and prompts stay. The removals are reported as one execution
  event and are never staged by `repo.commit`, so they do not reach the repository; an
  agent therefore cannot commit changes to those paths either. `repo.commit` also leaves
  out what ORBIT writes itself (`AGENTS.md`, `opencode.json`, skills and policy hooks), at
  the top of the repository and in the `workspaceSubdir`. A long-running instance
  never has a checkout: each turn replaces only the agent definitions, and the other files
  are removed before its harness starts.
- **Environment scrubbing** (`process_env.rs`). The harness does not inherit the worker's
  environment. Only an allowlist is passed through (`PATH`, `HOME`, `USER`, `LANG`,
  `TMPDIR`, TLS certificate variables, and names starting with `XDG_` or `LC_`), plus the
  variables the adapter sets explicitly. `ORBIT_WORKER_TOKEN` and `ORBIT_API_URL` are
  never passed to the harness, even as explicit variables.

## Tool policy layer

Native harness tools and brokered connector tools share one per-call policy:

```text
harness tool call ──► worker broker /policy or /tools/call
                        │
                        ├─ platform decision (autonomy × approval mode × grant)
                        └─ tool policy rules (org defaults + agent rules)
                              → allow | require_approval | deny
```

- Rules live in `tool_policies` (migration `0019`), scoped to an org and optionally an
  agent. Agents inherit org rules; agent rules are added, not replaced.
- `evaluate_tool_call` (`crates/orbit-domain/src/tool_policy.rs`) combines the platform
  decision with matching rules. Platform denial always wins; rules can only make the
  decision stricter. With no matching rule the platform decision is also the default,
  with one exception: in a Claude Code run, a native tool ORBIT does not know needs
  approval where the platform would allow it, and only an `allow` rule that names the
  tool removes that approval (`evaluate_native_call` in `services/worker/src/broker.rs`).
- Matchers are AND-combined: tool glob, capability glob, effect, connection, path glob
  (lexically normalized, component-suffix aware) and command regex. Empty matchers match
  every call and are useful for a default `require_approval`.
- Precedence: platform `deny` → rule `deny` → `require_approval` → `allow`.
- Native and brokered connector tools both use their platform decision as floor and
  default. At L4/Auto an allowlisted native tool therefore runs without approval; at
  L3/Auto writes wait for approval; L1/L2 deny writes. Add an explicit
  `require_approval` rule to make a specific native tool ask again.
- The worker receives the effective rules in `WorkerExecutionContext.tool_policies` and
  hands them to the broker, which it starts for every OpenCode, Pi and Claude Code
  execution, with or without rules or a connector binding.
- `POST /policy` on the loopback broker (bearer: execution-scoped broker token) is the
  adapter hook for native tools: request `{ tool, arguments, argumentsHash?, origin?,
  agent? }` (`origin` and `agent` are described below; legacy
  `capability`/`effect`/`connection` are ignored; the effect is derived from the tool name,
  unknown tools count as `write`, and autonomy plus approval mode are applied through
  `evaluate_capability`). The response is the decision with `ruleId`, `ruleName`, `reason`,
  `impact` and `argumentsHash`, which the approval is bound to; a presented hash that does
  not match the arguments is denied. See `docs/guide/tool-policies.md`.
  `require_approval` creates a durable approval and blocks until it is decided or its own
  15-minute window expires (the execution timeout is paused meanwhile); expiry and
  rejection deny the call. An action a person rejected is denied without a new approval
  if the agent requests the identical capability and arguments again in the same run.
- Management API: `GET/POST /api/v1/tool-policies`, `PATCH/DELETE
  /api/v1/tool-policies/{id}` (`settings:read` / `settings:write`).
- Approvals record the rule, reason, impact and arguments for the reviewer. The
  `requestedAction` carries the arguments whole up to 64 KiB of serialised JSON, with
  `argumentsBytes` and `argumentsTruncated`; larger arguments become a string with the head,
  the tail and the number of bytes left out between them. Event and audit payloads keep
  shorter copies: long texts in it end with `[truncated: N bytes in total]`, and a payload
  that is still too long becomes one string that ends the same way. Every deny
  and approval is audited and emitted as a `tool_call` execution event.

What is enforced for native tools today:

- The worker starts the broker for every execution of a harness with native tools
  (OpenCode, Pi, Claude Code), whether or not the agent has connector tools or there are
  tool policy rules. The mock harness has no native tools: it gets a broker only when the
  agent is bound to a `mock` connection, for its scripted demo. The OpenCode adapter writes a plugin
  (`.opencode/plugins/orbit-policy.ts`) and the Pi adapter an extension
  (`.pi/extensions/orbit-policy.ts`). Both call `POST /policy` before **every** tool call,
  including tools they do not know by name, and block the call on any deny, error or
  missing broker. Unknown tools count as `write`, so a new tool fails closed.
- ORBIT's own MCP tools reach the hook under their MCP names (`orbit_<tool>` in
  OpenCode, `mcp__orbit__<tool>` in Pi). `/policy` lets them through, because the broker
  checks them when they are called, only when the hook also reports their origin as the
  ORBIT MCP server (`"origin": "orbit"`) (#401). A name alone proves nothing: a bare name
  (`github_issues_list`), a missing origin or another origin is checked as a native tool,
  where an unknown name is a `write`, and the run records a warning.
  - Pi: the extension reads the origin from Pi's tool registry (`pi.getAllTools()`):
    only tools registered by Pi's built-in MCP extension (`sourceInfo.path` =
    `builtin:mcp`) with the namespace `mcp__orbit` count. Without that API, no origin is
    sent and ORBIT's tools are checked as native tools (fail closed).
  - OpenCode: the plugin reports `orbit` for ids starting with `orbit_`. ORBIT replaces
    the workspace's MCP servers with its own, and the adapter refuses to start
    (`invalid_config`) when the workspace has custom tool files
    (`.opencode/tool[s]/orbit.*`, `orbit_*.*`) that OpenCode would name `orbit_...`.
    Workspace plugins (`.opencode/plugins/`) can register tools of any name and run code
    when OpenCode loads them; ORBIT does not inspect them.
  - OpenCode per-agent connector scope (#982, ADR 0033): in a native team with
    `nativeSubagentConnections`, OpenCode permissions restrict ORBIT MCP tools by name.
    The primary's `opencode.json` carries `permissions` deny entries for connector tool
    actions outside its own bindings; each materialized subagent's `permissions` list
    allows its own tools and denies every other connector tool in the execution. Actions
    are OpenCode's `<server>_<tool>` names (`orbit_<tool>`), exact names rather than
    wildcards so one alias cannot shadow another. The V2 permission documentation defines
    matching and last-match-wins ordering. What was seen is that OpenCode 2.4.3 loads
    these rules (`opencode debug agents`). Not verified: that the pinned 2.3.0 does, and
    that either version refuses a call by them. ORBIT does not check the version, and the
    broker serves the call when OpenCode lets it through.
  - OpenCode helpers keep their own autonomy (#1023). The worker context carries each
    native helper's own level and approval mode (`input.team.subagents[].autonomy`, after
    the run's approval override and a fixed team autonomy, as for a step agent). The
    broker decides the calls of a helper whose own policy is stricter than the run's with
    the stricter of the two. The first agent, a helper that is no stricter and OpenCode's
    built-in agents keep the run's.
    - The plugin sends OpenCode's name of the calling agent with every check (`"agent"`,
      the name of the helper's file under `.opencode/agents/`). OpenCode is trusted to
      name the agent; the decision is the broker's.
    - An ORBIT tool is checked when it is called, and the MCP bridge does not say who
      calls. OpenCode asks its own permission before every MCP call, also one made from
      code, and the plugin answers by telling `/policy` the tool, the arguments and the
      agent. The broker decides the next `/tools/call` with that tool and those arguments
      (within 60 seconds) for that agent.
    - Where a run has a stricter helper, a check or call that names nobody is decided as
      the strictest helper's, and a call that a helper and another agent announce at the
      same time is the helper's first. Both only refuse more.
    - A helper at level 1 or 2 also gets no edit and shell tools in its agent file, and
      `experimental.subagent_depth` is written as 1 (OpenCode's default), so a helper
      cannot start a helper with another autonomy.
    - Two tests run this against the real program. `every_check_names_the_agent_that_calls`:
      a helper's own tool, an ORBIT tool it calls from code and a fetch from code each
      name the helper; every ORBIT tool call is announced once, just before it, with the
      arguments the broker then gets; and the helper a helper tries to start never runs.
      `opencode_helpers_keep_their_own_level_at_this_broker`: with the worker's own
      broker and bridge, under a first agent at level 4 a helper at level 1 writes no
      file and no note and still reads, and the note of a helper at level 3 waits for a
      person. Seen with 2.4.2 on macOS arm64; CI runs both with the pinned version.
    - In 2.3.0 a model can change a session's agent only from the parent session, by
      continuing the child with another agent. A helper has no child sessions.
    - The level limits a helper's own calls. It does not limit what the first agent does
      with the helper's answer, and the agents share one workspace.
- OpenCode's `execute` tool (code mode) runs model-written JavaScript in a confined
  runtime: no file system, process or timers, and of the modules tried only `crypto`
  loads. The `execute` call itself is not put to `/policy` and has no effect of its
  own. On 2.3.0 its code can reach OpenCode's own `tools.opencode.*`, ORBIT's
  `tools.orbit.*`, an empty `browser` namespace and `fetch`; a test pins that list, so a
  release that adds to it fails the suite until the addition is reviewed. Each is
  checked:
  - tools called from the code (`tools.orbit.*`, OpenCode's own) run through the same
    wrapped tools as a direct call, so they reach `/policy` or the broker's
    `/tools/call`;
  - `fetch` is not a tool call. OpenCode asks only its own `webfetch` permission, which
    the worker's web-fetch setting decides, so with web fetch allowed a request from
    code used to go out unchecked, with any method. The plugin now answers that
    permission question (`permission.hook("evaluate")`) by asking `/policy` as
    `webfetch` with `{ url, method }`: denied at L1/L2, an approval at L3, and so on,
    exactly as the `webfetch` tool. The request's body is not shown to a plugin, so no
    approval could cover what is sent: any method but `GET` and `HEAD` is refused
    outright. With web fetch off (the default), OpenCode refuses the `fetch` and the
    broker is not asked. An approval that takes longer than a few seconds while the
    code waits has not been tried.
  Tested on 2.3.0 on both paths (`opencode run` and an instance) in
  `crates/orbit-harness/tests/opencode_instance.rs`, and against the real broker at
  every autonomy level in `opencode_code_fetch_obeys_this_broker_at_every_autonomy_level`
  (`services/worker/src/broker.rs`).
- OpenCode connects to the tool bridge in the background. A prompt that arrives earlier
  runs without ORBIT's tools, and the turn still succeeds. An instance therefore asks
  `GET /api/mcp` before every turn until the bridge is connected. Not connected within
  30 seconds (or the turn's timeout, if shorter): the turn fails as `unavailable` and
  the model is not asked. If OpenCode tried and was refused, as in a turn without a
  broker, it is connected again once; if that fails too, the turn runs and a warning on
  the timeline says that it has no ORBIT tools. On demand, `opencode run` sends its
  prompt at once, so the policy plugin holds it (`session.hook("prompt")`) for the same
  30 seconds. Without a connection it refuses the prompt, the model is not asked and the
  execution fails as `unavailable`. That includes a bridge that was refused: the worker
  configures the bridge only when the run has a broker.
- OpenCode keeps plugins, tool servers, permission requests and questions per directory,
  and takes two spellings of one directory (a symlink) for two. The adapter opens a
  session under the resolved path, and asks for these with `location[directory]` set to
  the session's own spelling. A plain `directory=` is ignored, and without the parameter
  the server answers for the directory it was started in (2.3.0).
- OpenCode skips a plugin that does not load and runs on without it, saying nothing
  (2.3.0: a `setup` that throws, a file that does not parse, a missing file, a pass over
  the tools that throws). The tools then run unchecked, so the adapter does not let a
  run go on without the policy plugin. The plugin writes a proof file
  (`ORBIT_POLICY_PROOF_FILE`: new for every OpenCode process, outside the workspace)
  once it has registered its checks and wrapped the tools.
  - **Instance.** Before the session is opened the adapter asks the server
    (`GET /api/plugin`, which also makes it load the directory's plugins)
    until ORBIT's own plugin file is listed as `active` and the proof is there. Listed
    as failed, not listed, or not in time: `start_instance` fails and the server is
    ended; no model was asked. The same is asked before every turn, so an instance
    whose plugin stopped later (OpenCode disables a plugin whose pass over the tools
    throws) fails before that turn's prompt.
  - **On demand.** `opencode run` cannot be asked which plugins it loaded, loads them
    only once the prompt is in, and writes its first event when the model's first
    answer is in. The adapter therefore starts OpenCode once before the run
    (`opencode debug agents --standalone`, same directory and environment: it loads
    the plugins, has them wrap the tools, asks no model and ends; 0.4 to 0.5 s on
    2.3.0 in the worker image) and requires the proof. Without it the execution
    fails and `opencode run` is not started. What this shows is that this build of
    OpenCode loads the plugin in this workspace; the run is another process. The run
    has to give the proof again, and the adapter looks at its first event. Without
    the proof the execution is stopped and fails there, which reports an unchecked
    run and does not prevent one: tool calls have usually run by then, and how many
    is not bounded (in the test the model answers at once, and its write is done and
    a second model request is out before the run is stopped).
  - Either way the execution fails with a `protocol` error that names the policy
    plugin and is not retryable.
  - Not covered: a plugin that OpenCode disables in the middle of an on-demand run or
    of a turn (an instance notices before its next turn); a workspace plugin, which
    runs inside OpenCode and could write the proof itself (see above). `standalone:
    false` was tried once by hand (it ran and was checked) and has no test.
  Tested on 2.3.0 in `crates/orbit-harness/tests/opencode_instance.rs`
  (`a_policy_plugin_that_is_not_in_effect_stops_the_run` on both paths,
  `a_plugin_that_is_missing_only_in_the_run_fails_the_run`,
  `an_instance_whose_policy_plugin_stops_takes_no_further_turn`).
- Claude Code is `available` (tested with 2.1.337, see above). No built-in harness is
  scaffolded; a scaffolded harness could run for testing, a planned one cannot.

**Autonomy baseline for native tools (enforced by the adapter, independent of the
broker).** Adapters derive a native-tool baseline from `request.autonomy` and never rely
on the broker or `/policy` being present:

- Pi: at `<= RECOMMEND` only `read,grep,find,ls,codemode` are enabled. `codemode` runs a
  model-written JavaScript script in a QuickJS sandbox with no file system, process or
  network access of its own; the script reaches the agent's tools only through Pi's tool
  pipeline (`ctx.executeTool`), so each nested call fires the same `tool_call` hook
  (with `parentToolCallId`) and is checked by `/policy` with its own effect. The broker
  therefore classifies the `codemode` call itself as `read`, like `task`/`subagent`.
  Scripts can also run Pi's classifier models (`models.classify()`), which use the
  configured model provider. This was read from the Pi 0.99.2 sources; it has not been
  checked against a live run of the tested Pi version.
- OpenCode: at `<= RECOMMEND` the generated `opencode.json` denies `bash`, `edit`,
  `write`, `patch`, `multiedit` and `apply_patch` (`permission` = `deny`, and hidden via
  `tools` = `false`), and `--auto` is never passed, regardless of the `autoApprove`
  harness setting. Read-only tools (`read`, `grep`, `glob`, `list`) stay allowed; web
  tools keep their own default (denied unless enabled). Above `RECOMMEND` there is no
  baseline and `--auto` keeps its default.
- Worker-profile `nativeToolPermissions` are merged onto the baseline and can only make a
  tool stricter (`deny` > `ask` > `allow`); they never loosen it.

Approval mode therefore applies to native tools in every run of these harnesses, also
for an agent without connectors or tool policy rules (#303; previously the broker only
started when one of those existed, see #110).

### Kubernetes inventory

The read capability `workloads.inventory` projects a namespace PodList to a
version 1 snapshot of pod-backed containers. The broker supplies the connection
identity. A revision is the controller revision hash or pod template hash when
present. The owner is the immediate controlling object. Desired images come
from pod specs, observed IDs from matching container statuses. Missing runtime
IDs are unknown. For desired state, grant
`deployments.inventory` separately and allow the deployments resource.
This lists Deployment templates in one namespace, including zero replicas,
with deployment UID, rollout revision when present, replica target and init
and regular images. No pod or cluster reads are needed. The independently
paged `deployment-list-v1` projection has its own coverage and resource
version. Differences count template containers keyed by deployment UID,
container type and name. A replica or revision change also changes the row.
Never infer running content from desired state or compare across projections.
Compare authorized snapshots only within one connection and namespace.
Incomplete scans cannot establish absence. Never use a snapshot as authority
to change a workload.

Optional `artifactName` selects a declared inventory output. The broker stores
the projection through the existing artifact API. Limits fail explicitly.
`compareWith` accepts only an inventory reference handed to this step.
Differences from an earlier agent artifact are advisory. A stored artifact
does not independently establish the truth of its contents.

## Dispatch manifests

At successful worker context resolution, ORBIT records an immutable manifest for
the dispatch before releasing the context. The execution ID and dispatch start
time identify the attempt. A later context fetch cannot replace its record.
No prompt, skill source, environment value, provider configuration, tool argument
or rule text belongs in this contract. The skill digest covers content and files.
The policy digest covers resolved rules, grants and effective autonomy. CLI flags
record the presence of injected tokens, never their values.

The manifest describes what the API resolved at dispatch. A harness may select
a model internally. Unreported versions and image digests are null. A mutable
image tag or a harness release tested in CI cannot establish binary identity.
Older runs have no backfilled manifest. Reruns resolve current permissions again.

### Telemetry evidence

The separately granted Kubernetes read capability `pods.log_signals` requires
an explicit namespace, pod and container. It uses the pod log allowlist and
returns only timestamped signal categories. The legacy `pods.logs` capability
exposes untrusted text and should be withheld from signal-only roles.

Grant `pods.revision_signals` separately for incident correlation. It requires
both pod and pod log resource access. Supply the inventory pod UID and
revision along with namespace, pod and container. The reader checks the pod
identity, template hash, container ID and restart count before and after the
log read. Previous logs require the last terminated container ID. Missing
or changed identity discards the result. These checks detect observed changes
across a read. Kubernetes does not offer an atomic pod and log snapshot.
Name-only signals cannot establish workload identity.

**Not connected yet:** the reads of Prometheus, Loki and log files described below are
library code in the worker (`services/worker/src/telemetry.rs`). No setting or capability
uses them.

For revision-bound Prometheus and Loki reads, configure exact labels for
namespace, pod UID and revision. Responses missing any requested match are
refused. Do not silently downgrade to a broader selector.

Scoped log readers emit typed signals and timestamps. Messages and labels are
untrusted and excluded. A log window is half open. A metrics window samples
one series at one-minute intervals through its end, for at most an hour.
Minimum (service health), maximum (pressure) and counter increase (restarts)
are operator rules. Empty, delayed, discontinuous or reset evidence cannot
establish recovery. The reader accepts a fixed metric or stream selector from
trusted configuration. The caller must reauthorize every read. No general
query, host path or shell is an agent input.

### Incident review

Organization owners and admins with audit read access can list incidents at
`GET /api/v1/incidents` and inspect `GET /api/v1/incidents/{id}/history`.
Both endpoints return up to 100 rows. Continue with `after` set to the last
incident ID or the last transition version respectively. The list includes
resolved incidents. It exposes source identifiers and sequence numbers,
without observation keys, raw payloads or credentials.

With execution create permission, the same operator can submit a phase and
severity to `POST /api/v1/incidents/{id}/history` using the current
`expectedVersion` and `observedSequence` from the list. The operator becomes
the owner of that transition. Reload on conflict. Resolution requires fresh
quiet evidence after entering observation. No phase change starts a run,
authorizes recovery or writes to the observed system.

### Registry evidence

**Not connected yet:** this section describes library code in the worker
(`services/worker/src/registry.rs`). No setting or capability uses it.

Only an explicitly configured HTTPS origin and repository may supply manifest
metadata. Resolve tags without redirects, discovery, blob reads or writes. Verify
the raw content digest and retain the reference and platform selection.
An index needs an unambiguous platform match. Single manifests have no
independently verified platform until matched with external platform evidence.

For inventory verification the operator binds the runtime repository to
the registry repository explicitly, including any mirror mapping. Accept
only a repository-qualified runtime digest from that exact image scope.
Re-read the immutable manifest, resolve any index to a unique platform
descriptor and verify the child by digest. Verify the digest and platform
fields of its image configuration before comparison. Only the platform
manifest digest is returned. Configuration bytes stay local to the reader.
This separate check reads only the referenced image config blob, never layers.
These reads are bounded and follow no redirects. A missing platform or
unreadable image leaves the result unverified.
An opaque runtime image ID cannot establish manifest compliance. Compare only
known manifest identities against a trusted baseline for the same repository
and platform. No inferred version ordering or deployment authority.

### Internal report acceptance

Creating a report artifact leaves it stored. An authenticated recipient can
acknowledge a report they can read and use with
`POST /api/v1/artifacts/{artifact_id}/accept-report` and the exact `digest`
from the artifact detail. This requires execution read and create permissions
and an active account. The caller cannot supply a recipient or destination.
The receipt identifies the artifact, recipient, digest and first acceptance
time. Retrying after a lost response returns the same receipt while access
and the stored bytes remain valid. Revocation and expiry block retries.
Receipts contain no report content and disappear with the artifact.

This records an explicit acknowledgement by the caller. It neither grants
access nor establishes delivery to an external output, satisfaction of a
work contract, or the accuracy of an agent's claims.
