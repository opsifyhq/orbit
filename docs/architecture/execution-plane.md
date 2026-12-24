# Execution Plane

The execution plane is everything that runs agent work: the worker, the launcher that
starts workers, the harness processes, and the tool broker that sits between a harness and
the outside world. `orbit-api` never runs agent tasks; it persists intent and serves the
worker protocol.

## Processes and privileges

| Process | Binary | Holds | Does not hold |
|---|---|---|---|
| Worker | `orbit-worker` (`services/worker`) | a scoped worker token, `ORBIT_API_URL`, and per execution the leased credentials it fetched | database URL, master key, event bus access, cluster rights; Docker rights only with the `docker` execution driver, which needs the Docker socket (see below) |
| Launcher | `services/launcher` | Docker socket or Kubernetes workload RBAC, a shared secret (`ORBIT_LAUNCHER_TOKEN`) the API uses to call it, and the worker token of each launch only while starting it | the database, the master key, agent data |
| API | `orbit-api` | database, `ORBIT_MASTER_KEY`, secret decryption | Docker socket and workload RBAC |
| Harness | child of the worker | the execution workspace, a scrubbed environment and the broker URL and token of its own execution | the worker token and API URL; connector credentials, except a credential an [environment mapping](#environment-mappings) with a `connectionId` puts into its environment (never a Kubernetes one) and the GitHub or GitLab token of a profile with `allowGh` or `allowGlab` ([CLI tools](../guide/cli-tools.md)) |
| Tool broker | thread of the worker | one execution-scoped bearer token, the leased connector credential | anything beyond that execution |

The worker is token-only: it claims work, reports events and fetches what it needs
through `/api/v1/worker/*` (see the API page). The launcher is optional; it is the only
component with container or cluster privileges, and it receives already-authorized launch
requests from the API.

## Worker

A worker registers with a heartbeat (`GET /api/v1/workers` lists them), advertising its
build version, the connector kinds its broker can serve and the command-line tools it
found. Its claim request (`POST /api/v1/worker/claim`) carries `connectors` and `tools`.
It only claims executions whose harness, target and agent connectors it supports, and
whose `requiredTools` are all among its tools. An older worker that does not advertise
Exchange therefore cannot take an Exchange run, and one that sends no `tools` takes only
runs that need none ([ADR 0018](../decisions/0018-worker-tool-palette.md)). It then resolves the harness
adapter and runs the execution. Execution always selects one agent version; the worker fetches the agent spec,
skills, connector grants and the effective tool policies through the token API for each
execution (`GET /api/v1/worker/executions/{id}/context`).

For work under a completion policy the worker also declares what it guarantees per code
host ([ADR 0020](../decisions/0020-shared-delivery-contracts.md#broker-only-access-703)):
`guarantees` and `isolation` (where it found a code-host credential in its harness's
reach) in the heartbeat, `guarantees` in the claim, and the `x-orbit-worker-guarantees`
header on every context request: a worker started for one execution never claims, and
the container of the Docker driver is not the worker that claimed. An execution's
`requiredGuarantees` must all be covered by what the API credits the worker with, or
the claim skips it, and a context request that does not cover them fails the execution
before anything is handed out. The context carries `brokerOnly` (`codeHost`, `profile`); for such a run the
worker starts the harness without system or global Git configuration and without a
terminal prompt.

- **Long-lived mode** (the default): a worker polls and runs up to
  `ORBIT_WORKER_CONCURRENCY` executions (default 4). It reports that limit with its
  heartbeat (`concurrency`), and `GET /api/v1/workers` gives `freeSlots`: the limit less the
  executions it holds. A worker that does not report it has no `freeSlots`, which means
  unknown, not full.
- **Single-execution mode**: when `ORBIT_SINGLE_EXECUTION_ID` is set, the worker runs that
  one execution, reports `offline` and exits. It handles SIGTERM as a cancel, because it
  is PID 1 in its container.
- **Execution driver** (`ORBIT_EXECUTION_DRIVER`): `process` runs the harness as a child
  process. A `docker` driver runs each execution in a short-lived container started by the
  worker itself, which needs the Docker socket; that is root-equivalent and intended for
  single-user installations.
- **Instances** (`ORBIT_WORKER_INSTANCES=true`, off by default): a long-lived worker with
  the `process` driver keeps one harness instance per continuous runtime and runs that
  runtime's executions on it as turns. One worker at a time holds a runtime's instance,
  through a lease with a fencing token in the control plane. The mock harness and
  OpenCode support instances; see
  [the runtime contract](runtime-contract.md#the-instance-lease).

## Launcher and worker launches

A worker profile describes a worker (harness, image, target, resources). Launching a
profile (`POST /api/v1/worker-profiles/{id}/launch`) creates a `WorkerLaunch`:

1. The API issues a new scoped worker token for the launch (`orbit_wk_…`, bound to the
   profile) and records the launch.
2. The API calls the launcher (`POST /launches`) with the token and the profile's
   settings. The launcher starts the workload and passes the token and profile
   environment through a per-launch Secret (Kubernetes) or an env file (Docker), never
   through the Deployment or Job spec or the command line.
3. The worker heartbeats and appears in the worker list.

Two shapes exist on Kubernetes:

| | Long-lived worker | Single-execution worker |
|---|---|---|
| Created for | a profile (manual launch) | one execution (a team with `autoLaunch` launches one per step) |
| Workload | Deployment, recreated after eviction | Job with `backoffLimit: 0`, a deadline derived from the execution timeout plus the approval budget, and a 300 second TTL |
| Reuse | an existing live launch of the profile is reused | always a new, isolated launch |

Worker pods do not mount a service-account token, run as non-root, and drop all
capabilities.

Token lifecycle: the token is revoked when the launch is stopped, when launching fails,
and by the API's reaper three minutes after the single execution of a launch has finished,
so that the worker can repeat a report whose answer was lost. Stopping or
archiving a launch is done through `POST /api/v1/worker-launches/{id}/{stop,archive}`.

## Tool broker and MCP bridge

The worker starts a tool broker for every OpenCode, Pi and Claude Code execution, whether
or not the agent has connector tools or tool policies apply; the mock harness runs without
one. The broker is an HTTP server on `127.0.0.1` with a random port and a random bearer
token that exists only for that execution. A long-running instance is configured with a
stable loopback endpoint instead, which forwards to the broker of the turn in progress and
refuses calls between turns.

- `GET /tools` and `POST /tools/call` serve brokered connector tools (GitHub, GitLab,
  Kubernetes, X, S3 and Exchange). The broker only exposes capabilities that are in both
  the connector manifest and the agent's binding. It checks autonomy, approval mode,
  grants and tool policy rules before every call, creates approvals through the API and
  waits for the decision, and fetches the connector credential from the API only for the call
  (`GET /api/v1/worker/connections/{id}`). The credential never reaches the harness.
- A workflow step that declares outcomes is also served `report_outcome`, the
  platform's own tool (`crates/orbit-contracts/src/step_result.rs`, #610). It has no connector and no credential and changes nothing outside ORBIT, so
  connector policy and approvals do not apply to it; `POST /policy` allows it when it
  comes from the ORBIT MCP server. The broker checks the label against the step's
  outcomes, sends it with a call id to
  `POST /api/v1/worker/executions/{id}/step-outcome` and records the call as a
  `tool_call` event. The API checks the label again against the run and stores the
  first report. A step with outcomes gets a broker for this tool even when its agent
  has no connector tools. A recorded or refused report writes a `tool.call.executed`
  or `tool.call.failed` audit row. A step that declares an `outputSchema` reports one
  object of that shape with the label ([ADR 0027](../decisions/0027-step-data-handoff.md)):
  the broker checks it, the API checks it again and stores it with the label, and
  events and audit rows carry its size and digest, not its text. A real OpenCode has
  reported through the tool, with and without data
  ([runtime contract](runtime-contract.md)); Pi and Claude Code have not.
- A workflow step that declares artifacts, or was handed some, gets the broker
  tools `store_artifact` and `read_artifact`. A read goes to
  `GET /api/v1/worker/executions/{id}/artifacts/{artifactId}`, where the API works
  out again whether this step was handed that artifact.
- A worker may store typed artifacts for a running execution with
  `POST /api/v1/worker/executions/{id}/artifacts`
  ([ADR 0029](../decisions/0029-typed-artifacts.md)). The API reads the producer
  from the execution, not from the request. The broker posts here for `store_artifact`
  and for the Kubernetes `workloads.inventory` and `deployments.inventory` tools when
  the call names an `artifactName`; a harness reaches the route only through them.
- The harness reaches those tools over MCP. The harness spawns a stdio bridge,
  `orbit-worker mcp-broker` by default (`ORBIT_MCP_BROKER_BIN` overrides it), which
  forwards `tools/list` and `tools/call` to the broker with `ORBIT_BROKER_URL` and
  `ORBIT_BROKER_TOKEN`. The same bridge is available as the `orbit-worker mcp-broker`
  subcommand.
- `POST /policy` is the hook for native harness tools. The OpenCode plugin, the Pi
  extension and the Claude Code `PreToolUse` hook call it before each native tool runs;
  any deny, error or missing broker blocks the call. The decision combines the platform decision (autonomy, approval mode) with
  tool policy rules, and an approval is bound to a hash of the arguments. The runtime
  contract page lists what is enforced for native tools.

## Environment mappings

An environment mapping maps a connection credential or a secret to an environment
variable. Mappings are managed under `/api/v1/env-mappings` and attached to a worker
profile. At execution start the worker calls `GET /api/v1/worker/env`; the API resolves
the profile's mappings, decrypts the referenced credentials and returns name and value
pairs. The worker passes them to the harness as `extra_env` so skill scripts can use
them. Mappings store references only, and the values are never put in events or logs.
Agent Teams can add mappings to every step with `envMappingIds`.
