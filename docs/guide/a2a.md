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

The `/invoke` form is also served for clients that discover under a path:

```text
http://orbit.example.com/a2a/agents/<agent-id>/invoke/.well-known/agent-card.json
```

Unpublished resources return `404`; the card and JSON-RPC endpoint are both access checked.

API:

```bash
curl -X POST "$ORBIT/a2a/agents/$AGENT/a2a" \
  -H "Authorization: Bearer $ORBIT_TOKEN" \
  -H 'content-type: application/json' \
  -d '{"enabled":true}'
```

and the same for `/api/v1/agent-teams/<team-id>/a2a` with `settings:write` plus manage access.

## LiteLLM

Register the Agent Card URL above as a LiteLLM A2A agent and configure the same ORBIT bearer
token for its requests. The card advertises JSON-RPC over HTTP with bearer security. The
`/invoke` card form exists for LiteLLM's path-style discovery; the card's `url` keeps pointing
at the JSON-RPC endpoint.

## JSON-RPC

The endpoint accepts the A2A methods:

- `message/send` (and the legacy `tasks/send` alias)
- `tasks/get`
- `tasks/cancel`

Task ids are stable and carry their resource:

```text
agent:<agent-id>:<execution-id>
team:<team-id>:<team-run-id>
```

`messageId` is used as ORBIT's idempotency key, so retrying the same A2A message returns the
same task instead of creating duplicate work. `contextId` is echoed in the task; mapping it
to a resumable harness session is not implemented yet.

Status mapping:

| ORBIT | A2A |
|---|---|
| queued / dispatched | `submitted` |
| running | `working` |
| awaiting approval | `input-required` |
| succeeded | `completed` |
| failed / timed_out | `failed` |
| cancelled | `canceled` |

The final execution or team-run output is returned as a text artifact. Streaming, push
notifications and an outbound A2A client are not implemented.

## Security

- Every request needs a bearer/OIDC or scoped ORBIT API token.
- An unpublished resource is not discoverable.
- The caller needs view access for the card and use access for starting a run.
- Starting an execution/team run uses the same preflight, policy, approval and audit paths.
- A2A never uses a system or nil user and does not bypass autonomy.

See [#424](https://github.com/opsifyhq/orbit/issues/424) for the remaining LiteLLM
interoperability and streaming work.
