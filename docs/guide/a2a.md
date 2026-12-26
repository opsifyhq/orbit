# A2A agents

ORBIT can publish an agent or Agent Team as an inbound **A2A (Agent2Agent)** server. This
is separate from MCP: A2A is the agent-to-agent boundary, MCP remains the tool boundary.

A2A requests use the caller's ORBIT bearer token. They resolve to a real user principal and
go through the same access, use, autonomy, approval, rate-limit and audit checks as a run
started from the UI or API.

## Publish a resource

On an agent or Agent Team page, open **A2A** and choose **Publish as A2A**. The card shows the
Agent Card URL:

```text
http://orbit.example.com/a2a/agents/<agent-id>/.well-known/agent-card.json
http://orbit.example.com/a2a/teams/<team-id>/.well-known/agent-card.json
```

The pre-0.3 card path `/.well-known/agent.json` is accepted as an alias for
`.well-known/agent-card.json` (including under `/invoke`), for clients such as older
LiteLLM versions. Give LiteLLM the resource base URL (`.../a2a/agents/<id>`), not the full
card file URL, if it appends the well-known path itself; otherwise it requests
`.../agent-card.json/agent.json` and discovery fails.

The `/invoke` form is also served for clients that discover under a path:

```text
http://orbit.example.com/a2a/agents/<agent-id>/invoke/.well-known/agent-card.json
```

Unpublished resources return `404`; the card and JSON-RPC endpoint are both access checked.

API:

```bash
curl -X POST "$ORBIT/api/v1/agents/$AGENT/a2a" \
  -H "Authorization: Bearer $ORBIT_TOKEN" \
  -H 'content-type: application/json' \
  -d '{"enabled":true}'
```

Publishing an agent needs `agents:write` plus manage access. The same call to
`/api/v1/agent-teams/<team-id>/a2a` needs `settings:write` plus manage access.

## LiteLLM

Register the Agent Card URL above as a LiteLLM A2A agent and configure the same ORBIT bearer
token for its requests. The card advertises JSON-RPC over HTTP with bearer security. The
`/invoke` card form exists for LiteLLM's path-style discovery; the card's `url` keeps pointing
at the JSON-RPC endpoint.

## Versions

The endpoint speaks A2A 0.3 and A2A 1.0, as their specifications 0.3.0 and 1.0.1 describe
them. The `A2A-Version` request header chooses: `0.3` or `1.0` (`0.3.0` and `1.0.0` are
read the same). A request without the header is read as 0.3, which A2A 1.0 requires of a
server. Any other value is refused with `400`. Send the version as a header: the
`?A2A-Version=` query parameter that 1.0 also allows is not read. The response names the
version it used in its `a2a-version` header, as `0.3.0` or `1.0.0`.

A request is read and answered in the version it names:

| | 0.3 | 1.0 |
|---|---|---|
| Send a message | `message/send` (and the legacy `tasks/send`) | `SendMessage` |
| Send and follow | `message/stream` | `SendStreamingMessage` |
| Read a task | `tasks/get` | `GetTask` |
| Cancel a task | `tasks/cancel` | `CancelTask` |
| Follow a task | `tasks/resubscribe` | `SubscribeToTask` |
| Answer to a sent message | the task | `{ "task": … }` |
| Answer to read and cancel | the task | the task |
| Task, message and parts | each has a `kind` | no `kind`; a text part is `{ "text": … }` |
| Role of an answer | `agent` | `ROLE_AGENT` |

A method name of the other version is not a method: it is answered with JSON-RPC `-32601`,
like an unknown name, and starts nothing. Under 1.0, `ListTasks` and `GetExtendedAgentCard`
are answered with `-32004` (not supported) and the push notification methods with `-32003`.

A sent message is answered at once, with the task as it is then, in both versions. ORBIT
does not wait for the run to end: the `blocking` setting of 0.3 is not read, and 1.0's
rule to wait unless the request sets `returnImmediately` is not followed. Read the task
again with `tasks/get` or `GetTask`, or follow it with a stream.

The Agent Card comes in the shape of the version asked for, and both shapes list both
versions in `supportedInterfaces`, at the same address, with the version asked for first.
The 0.3 card also has `url`, `protocolVersion` (`0.3.0`), `preferredTransport` and
`security`. The 1.0 card has none of these and names the bearer token in
`securityRequirements`.

## JSON-RPC

Task ids are stable and carry their resource:

```text
agent:<agent-id>:<execution-id>
team:<team-id>:<team-run-id>
```

`messageId` is used as ORBIT's idempotency key, so retrying the same A2A message returns the
same task instead of creating duplicate work. An id longer than 153 bytes (154 for a team)
is refused. For an agent, `contextId` resumes the latest
recorded harness session for that agent and context. Team contexts are echoed but team steps
are not resumed across runs yet.

Status mapping:

| ORBIT | A2A 0.3 | A2A 1.0 |
|---|---|---|
| queued / dispatched | `submitted` | `TASK_STATE_SUBMITTED` |
| running | `working` | `TASK_STATE_WORKING` |
| awaiting approval | `input-required` | `TASK_STATE_INPUT_REQUIRED` |
| succeeded | `completed` | `TASK_STATE_COMPLETED` |
| failed / timed_out | `failed` | `TASK_STATE_FAILED` |
| cancelled | `canceled` | `TASK_STATE_CANCELED` |
| rejected (executions only) | `rejected` | `TASK_STATE_REJECTED` |
| any other status | `unknown` | `TASK_STATE_UNSPECIFIED` |

The final execution or team-run output is returned as a text artifact. Push notifications
and an outbound A2A client remain out of scope (the former is explicitly out of scope in
#424).

## Streaming

`message/stream` and `tasks/resubscribe` (1.0: `SendStreamingMessage` and
`SubscribeToTask`) answer with server-sent events. The Agent Card says so in
`capabilities.streaming`. Each event has only a `data` line, and that line is a JSON-RPC
response with the `id` of the request that opened the stream:

| Event | `result` in 0.3 | `result` in 1.0 |
|---|---|---|
| First: the task as it is | the task (`kind: task`) | `{ "task": … }` |
| The status changed | `kind: status-update` with `taskId`, `contextId`, `status`, `final` | `{ "statusUpdate": { "taskId", "contextId", "status" } }` |
| The run completed with output, before its last status | `kind: artifact-update` with `taskId`, `contextId`, `artifact`, `lastChunk` | `{ "artifactUpdate": { … } }` |

The task is sent once. ORBIT then looks at the run every second and sends an event only
when its status or text changed. The stream ends after the event of a terminal state
(completed, failed, canceled or rejected); in 0.3 that event has `final: true`. A run that
waits for an approval keeps its stream open.

If the task can no longer be read, for example because the agent was unpublished, the
stream ends with a JSON-RPC error in place of a result: `-32001` when the task is not
found, `-32603` otherwise. A request that fails before the stream starts is answered with
ORBIT's error envelope and its HTTP status, like every other A2A call.

Following a task that has already ended differs by version: `tasks/resubscribe` answers
the task once and ends, `SubscribeToTask` is answered with JSON-RPC `-32004`.

## Security

- Every request needs a bearer/OIDC or scoped ORBIT API token.
- An unpublished resource is not discoverable.
- The caller needs view access for the card and use access for starting a run.
- Every JSON-RPC method answers with a task, so the token needs the permission that reads
  the run through the REST API: `executions:read` for an agent, `harnesses:read` for an
  Agent Team. Starting a run (`message/send`, `message/stream`) also needs
  `executions:create`, and `tasks/cancel` needs `executions:cancel`. The 1.0 names of
  these methods need the same.
- A task id reaches only runs of the agent or team in its endpoint. A task id that names
  another resource's run, or a run that does not exist, is answered as not found.
- Starting an execution/team run uses the same preflight, policy, approval and audit paths.
- A2A never uses a system or nil user and does not bypass autonomy.

See [#424](https://github.com/opsifyhq/orbit/issues/424) for the remaining LiteLLM
interoperability work.
