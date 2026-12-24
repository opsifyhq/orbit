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
at the JSON-RPC endpoint. The server negotiates `A2A-Version` `0.3.0` or `1.0.0` (missing
header defaults to `0.3.0`) and returns the chosen version in the response and card.

## JSON-RPC

The endpoint accepts the A2A methods:

- `message/send` (and the legacy `tasks/send` alias)
- `message/stream` (SSE snapshots of the task)
- `tasks/get`
- `tasks/cancel`
- `tasks/resubscribe` (SSE snapshots of an existing task)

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

| ORBIT | A2A |
|---|---|
| queued / dispatched | `submitted` |
| running | `working` |
| awaiting approval | `input-required` |
| succeeded | `completed` |
| failed / timed_out | `failed` |
| cancelled | `canceled` |
| rejected (executions only) | `rejected` |

The final execution or team-run output is returned as a text artifact. `message/stream` and
`tasks/resubscribe` emit task snapshots as SSE until a terminal state. Push notifications and
an outbound A2A client remain out of scope (the former is explicitly out of scope in #424).

## Security

- Every request needs a bearer/OIDC or scoped ORBIT API token.
- An unpublished resource is not discoverable.
- The caller needs view access for the card and use access for starting a run.
- Every JSON-RPC method answers with a task, so the token needs the permission that reads
  the run through the REST API: `executions:read` for an agent, `harnesses:read` for an
  Agent Team. Starting a run (`message/send`, `message/stream`) also needs
  `executions:create`, and `tasks/cancel` needs `executions:cancel`.
- A task id reaches only runs of the agent or team in its endpoint. A task id that names
  another resource's run, or a run that does not exist, is answered as not found.
- Starting an execution/team run uses the same preflight, policy, approval and audit paths.
- A2A never uses a system or nil user and does not bypass autonomy.

See [#424](https://github.com/opsifyhq/orbit/issues/424) for the remaining LiteLLM
interoperability work.
