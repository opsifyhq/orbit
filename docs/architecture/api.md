# API Design (`/api/v1`)

OpenAPI document: `GET /api/v1/openapi.json`; interactive reference: `GET /docs`.

The document is built from the handler annotations in `crates/orbit-api`. It is also
committed as `packages/api-client/openapi.json`, and the TypeScript client
(`packages/api-client/src/schema.d.ts`) is generated from that file by `pnpm api:generate`,
which needs no running API or database. Three checks keep them in step: a Rust test
compares the router with the document, a second one compares the document with the
committed file, and CI runs `pnpm api:generate --check` for the TypeScript types. The
OpenAPI document is the complete and authoritative list of operations; the table below is
an overview.

## Conventions

- JSON only (`application/json`), camelCase field and query parameter names, UTC RFC 3339
  timestamps, UUIDv7 identifiers. Connector bindings use `connectionId` (a `connection_id`
  key is ignored); a team step's `activatedBy` is an array of `{ "edge", "step" }` objects.
- Authentication: `Authorization: Bearer <access_token | api_key>`. Native clients use
  OIDC access tokens; automation uses `orbit_sk_…` API tokens, workers use `orbit_wk_…`
  worker tokens.
- Every response carries `X-Request-Id`; errors include it as `requestId`.
- Every documented operation declares the shared `ErrorResponse` component for `400`, `401`,
  `403`, `404`, `409`, `422` and `429`. It wraps the error envelope below; specific status
  codes are enforced by auth, validation and autonomy checks in the platform. Worker-protocol
  routes are intentionally absent from the OpenAPI document altogether (see Worker API below).
- Unauthenticated/public routes (health, metrics, meta, OIDC helpers, OpenAPI/Swagger)
  are limited per client to `ORBIT_ANON_RATE_LIMIT_PER_MINUTE` requests per 60-second
  window (default 120). Excess requests return `429 rate_limited` in the standard
  envelope with `Retry-After`. Authenticated API routes and worker-protocol routes are
  not affected. The client is the TCP peer, or, when the peer is listed in
  `ORBIT_TRUSTED_PROXIES`, the right-most `X-Forwarded-For` hop that is not a trusted
  proxy. IPv6 clients are counted per /64.
- Idempotent execution creation: send an `Idempotency-Key` header or an `idempotencyKey`
  body field, at most 200 bytes (a longer key is a 422). Keys are scoped to the
  organization; a repeated key returns the execution that was already created, but only for
  the same agent (otherwise 409). Keys starting with `team:`, `trigger:`, `runtime:`, `rerun:`
  or `work:` are reserved for executions ORBIT creates itself and are rejected (422).
- Starting a team run takes a key of at most 200 bytes too, in the same header or field, and
  refuses the same reserved keys. Both
  rerun routes take the `Idempotency-Key` header: the same key for the same original returns
  the run the first request created.
- Every growing collection uses the same envelope: `?limit=100&cursor=<opaque>` returns
  `{ "items": [...], "nextCursor": null, "total": 42 }`. `limit` must be 1–500; an
  out-of-range value or malformed cursor is 400. `nextCursor` is passed back as `cursor`
  to fetch the next page. Execution events keep their replay-specific `afterSeq` cursor,
  but validate `limit` the same way; revocable token lists hide revoked tokens unless
  `includeRevoked=true`.
- Filtering, where documented: `?status=…&agentId=…&q=…`. Executions accept several
  statuses separated by commas (`status=failed,timed_out`); agents accept
  `status=current` for everything that is not archived.
- `PATCH` is always partial: fields left out keep their stored value. Full replacement
  is a separate operation, not a PATCH. Optimistic concurrency: `PATCH /api/v1/agents/{id}`
  accepts `expectedVersion`, the version the edit started from; a stale write is 409.
- `X-Request-Id` is only echoed when it is 1–128 characters of letters, digits, `.`, `_`
  or `-`; anything else is replaced by a generated UUID. Request targets over 8192 bytes
  are 414 and bodies over the configured limit are 413, both in the normal envelope.

### Status codes for common conditions

| Condition | Status | Code |
|---|---|---|
| Malformed JSON or invalid query value (including `limit`, `cursor`, `type`) | 400 | `bad_request` |
| Well-formed JSON body with invalid fields | 422 | `validation_error` |
| Target does not exist or is not visible to the caller | 404 | `not_found` |
| Requested state transition is not allowed from the current state | 409 | `conflict` |
| Optimistic-concurrency check failed (`expectedVersion`, `expectedUpdatedAt`) | 409 | `conflict` |
| Request target too long / body too large | 414 / 413 | `uri_too_long` / `payload_too_large` |

A terminal state is a conflict, never a malformed request: activating an active agent,
pausing a paused agent and cancelling a finished execution all return 409. A bad *query*
value is 400; 422 is reserved for a bad JSON *body*.

### Error envelope

```json
{
  "error": {
    "code": "validation_error",
    "message": "agent spec is invalid",
    "details": [{ "path": "spec.resources.timeoutSeconds", "message": "must be 1..=86400" }],
    "requestId": "01J…"
  }
}
```

| Status | Code |
|---|---|
| 400 | `bad_request` |
| 401 | `unauthorized` |
| 402 | `license_required` (the license does not include the feature), `license_limit` (a license limit is reached) |
| 403 | `forbidden` |
| 404 | `not_found` |
| 405, 406, 408, 413, 414, 415 | `method_not_allowed`, `not_acceptable`, `request_timeout`, `payload_too_large`, `uri_too_long`, `unsupported_media_type` |
| 409 | `conflict` |
| 422 | `validation_error`, with one `details` entry per field |
| 429 | `rate_limited` |
| 501 | `unsupported` |
| 502, 503, 504 | `bad_gateway` or `launcher_error`, `unavailable` or `launcher_unavailable`, `gateway_timeout` |
| other 5xx | `internal` |

The envelope is enforced centrally: a middleware in `orbit-api` rewrites any 4xx/5xx
response that is not already JSON (malformed path/query parameters, unknown routes,
`method_not_allowed`, `payload_too_large`, `unsupported_media_type`, ...) into the envelope,
keeping headers such as `Allow`. Successful responses, SSE streams, `HEAD` responses and the
Swagger UI (`/docs`) are never rewritten. Settings updates (`PUT /api/v1/settings/*`) are
validated with field-level `details` and recorded in the audit log.

A JSON body that does not match the request type (a missing field, a wrong type, or an
unknown field where the request type refuses unknown fields) is a 422 whose `details` entry names where decoding failed, for example path
`spec.connectors[0]`, with serde's reason as the message (``unknown field `foo` ``,
`invalid type: …`). A missing top-level field has path `body` and is named in the message
(``missing field `name` ``).

Text input shares two rules. A resource name is at most 120 characters (`name must be at
most 120 characters`); custom role names stay at 80. Text cannot contain NUL, which PostgreSQL
cannot store: a `\u0000` in a JSON body (`details` path `body`) or a `%00` in the path or
query string (path `path` or `query`) is a 422.

## Resources

Some answers say what the caller may do with the item, so that a client can leave out a button
that would be refused. `canManage` (one agent or skill; agent teams, connections, providers, variable sets, worker
setups and tool rules, also in their lists): change or share it.
`canUse` (agents, agent teams and connections, one skill, one execution): run it, propose a
change to it, test it; for an execution: cancel it, run it again or follow it up. `GET /api/v1/me`
lists the permissions the action needs as well. These fields are hints: every route checks again.

| Method & path | Purpose |
|---|---|
| **System** | |
| `GET /healthz`, `GET /readyz` | liveness / readiness (database gates; event bus reported as degraded) |
| `GET /metrics` | Prometheus metrics ([catalogue](../development/observability.md)); optional bearer token, optional dedicated port |
| `GET /api/v1/meta` | platform version, auth mode, capabilities |
| `GET /api/v1/docs` | embedded documentation index (sections and pages); authenticated |
| `GET /api/v1/docs/{*path}` | one page by slug (for example `architecture/overview`): JSON with Markdown, `?format=markdown`, or HTML (`?format=html` / `Accept: text/html`); a path under `assets/` returns an embedded image |
| `GET /api/v1/auth/oidc/config`, `POST /api/v1/auth/oidc/token` | browser sign-in helpers (unauthenticated) |
| **Account** | |
| `GET /api/v1/me` | current user, organization, role, permissions |
| `GET /api/v1/organizations/current` | current organization |
| `GET /api/v1/users`, `PATCH /api/v1/users/{id}` | organization members / change a member's role (`user.role_changed`) |
| `POST /api/v1/users` | add a person before their first sign-in: `email`, `displayName`, `role`, `teams` (`members:write`, and for each team the right to change its members; takes a seat; `409` for a known email; `user.created`) |
| `POST /api/v1/users/{id}/deactivate`, `POST /api/v1/users/{id}/reactivate` | stop or restore a person's access; nothing is deleted, reactivation takes a seat (`members:write`; `user.deactivated`, `user.reactivated`) |
| `GET/POST /api/v1/api-tokens`, `DELETE /api/v1/api-tokens/{id}` | list / create / revoke user API tokens |
| `GET /api/v1/dashboard/summary` | dashboard counters and recent activity |
| `GET /api/v1/dashboard/counters` | only what is at work or waits now (runs, approvals, changes); cheap enough to poll |
| `GET /api/v1/audit-logs` | audit trail; access-team changes are `access_team.created/updated/deleted/member_changed` (older entries keep `team.*`, which Agent Teams also use) |
| **Agents** | |
| `GET/POST /api/v1/agents` | list (filter, search) / create agent and version 1 |
| `GET /api/v1/agents/counts` | how many agents each status filter of the list shows, under the same search, team and visibility filters |
| `GET/PATCH/DELETE /api/v1/agents/{id}` | read / new version or metadata / archive |
| `POST /api/v1/agents/bulk/{activate,archive,delete}` | bulk activate / archive / permanent delete (1–500 deduped ids, `dryRun`, per-id failures) |
| `GET /api/v1/agents/{id}/delete-impact` | what a permanent delete would be refused for (`usedBy`) and what it would remove (`removes`) |
| `POST /api/v1/agents/{id}/activate` | draft, paused or archived → active (restores an archived agent) |
| `POST /api/v1/agents/{id}/pause` | active → paused |
| `POST /api/v1/agents/{id}/a2a` | publish (`{"enabled": true}`) or unpublish the agent as an A2A server; returns `enabled` and `cardUrl` ([A2A](../guide/a2a.md)) |
| `GET /api/v1/agents/{id}/versions` | immutable version history |
| `GET /api/v1/agents/{id}/versions/compare` | diff two versions (`from`, optional `to`, default the current version) |
| `POST /api/v1/agents/{id}/versions/{version}/restore` | make an earlier version the newest one (403 `review_required` when change review applies) |
| `POST /api/v1/agents/{id}/proposals` | propose a change ([change review](../guide/change-review.md)) |
| `GET /api/v1/change-proposals`, `GET /api/v1/change-proposals/{id}` | list (`status`, `resourceType`, `resourceId`, cursor) / read a proposal with its diff |
| `POST /api/v1/change-proposals/{id}/{approve,reject,withdraw}` | decide or withdraw a proposal |
| `GET /api/v1/agents/{id}/export` | YAML export (`orbit.io/v1`) |
| `GET/POST /api/v1/agents/{id}/runtime`, `POST …/runtime/stop`, `POST …/runtime/restart` | read / start / stop / restart the agent's continuous runtime. `phase` says what it is doing (`starting`, `running`, `degraded`, `stopping`, `stopped`) and `phaseReason` why it is starting or degraded. `instance` names the worker that keeps a harness instance alive for it, when one does. Restart needs `executions:cancel` and `executions:create`; it answers `409` for a runtime that is stopping and `404` when there is none |
| **Executions and approvals** | |
| `POST /api/v1/agents/{id}/executions` | start an execution (202); optional `placement`, `harness`, `idempotencyKey` |
| `GET /api/v1/agents/{id}/executions` | executions of one agent |
| `GET /api/v1/executions` | all executions (`status`, `agentId`, `archived`, `q`, cursor). `q` matches the agent's name, the run's name, the task, what its connector calls were aimed at (`acme/app #42`) and the run's ID, whole or from 8 characters on |
| `GET /api/v1/executions/{id}` | execution detail with output, error and usage |
| `GET /api/v1/executions/{id}/events` | stored events (`afterSeq`, `limit`, optional `kind`, `tool`, `q`) |
| `GET /api/v1/executions/{id}/events/stream` | SSE stream (replay, then tail) |
| `POST /api/v1/executions/{id}/cancel` | request cancellation |
| `POST /api/v1/executions/{id}/rerun` | run again with the same input; refused with 409 for a step of a team run |
| `GET /api/v1/approvals` | approval requests (`status`, `executionId`) for agents the caller sees; `canDecide` says which ones they may decide |
| `POST /api/v1/approvals/{id}/{approve,reject}` | decide an approval |
| **Agent teams** | |
| `GET/POST /api/v1/agent-teams` | list / create an agent team |
| `GET/PATCH/DELETE /api/v1/agent-teams/{id}` | read / update / delete a team |
| `POST /api/v1/agent-teams/{id}/a2a` | publish or unpublish the team as an A2A server |
| `GET/POST /api/v1/agent-teams/{id}/runs` | runs of one team / start a team run (`harness`, alias `harnessOverride`) |
| `GET/POST /api/v1/agent-teams/{id}/queue` | list / enqueue work items |
| `POST /api/v1/agent-teams/{id}/queue/{item_id}/{run,retry,requeue,cancel}` | queue item actions |
| `GET /api/v1/team-runs` | paged team runs (`archived`, `teamId`, `q`, `limit`, `cursor`; `ids` for up to 100 named runs, `details=false` without `input.definition` and `output`) |
| `GET /api/v1/team-runs/{id}` | one team run with its steps; `waitingForApproval` on the run and on a step says that a person has to decide |
| `POST /api/v1/team-runs/{id}/cancel` | cancel a running team run and request cancellation of its executions |
| `POST /api/v1/team-runs/{id}/rerun` | start a new run from a terminal run's input and definition snapshot (201); 409 while the run is active |
| **Build** | |
| `GET/POST /api/v1/skills`, `GET/PATCH/DELETE /api/v1/skills/{id}` | skills |
| `GET /api/v1/skills/{id}/versions`, `GET …/versions/{version}`, `GET …/versions/compare` | skill version history / one version / diff two versions (`from`, optional `to`) |
| `POST /api/v1/skills/{id}/versions/{version}/restore`, `POST /api/v1/skills/{id}/proposals` | restore an earlier version / propose a change |
| `POST /api/v1/skills/bulk/delete` | bulk permanent delete (1–500 deduped ids, `dryRun`, per-id failures); skills have no archive state (ADR 0013) |
| `GET/POST /api/v1/tool-policies`, `PATCH/DELETE /api/v1/tool-policies/{id}` | tool policies |
| `GET/POST /api/v1/triggers`, `PATCH/DELETE /api/v1/triggers/{id}` | triggers (only `manual` and `schedule` fire today). `lastRunId`, `lastRunAt`, `lastRunStatus` and `lastRunWaitingForApproval` in the list are the latest run it started: an execution, or a team run for a team's schedule. `canPause` and `canResume` say whether the caller may turn it off and on |
| `POST /api/v1/import`, `POST /api/v1/import/opencode` | import portable resources / an OpenCode configuration |
| `GET /api/v1/export/{resource}/{id}` | portable export of one resource |
| **Connect** | |
| `GET /api/v1/harnesses` | harness registry, capabilities and health |
| `GET/POST /api/v1/providers`, `GET/PATCH/DELETE /api/v1/providers/{id}` | model providers (secrets are never returned; `lastTest` is the stored result of the last connection test) |
| `GET /api/v1/providers/{id}/usage` | agents and agent teams that name the provider |
| `POST /api/v1/providers/{id}/test`, `POST /api/v1/providers/probe` | connectivity check of a saved provider (records the result; `?saveModels=false` leaves the model list alone) / of a configuration before saving |
| `GET /api/v1/connectors` | connector registry and manifests |
| `GET/POST /api/v1/connections`, `PATCH/DELETE /api/v1/connections/{id}` | connections |
| `GET /api/v1/connections/usage` | what uses each visible connection (agents, agent teams, environment mappings, worker profiles); others are counted in `hidden` |
| `POST /api/v1/connections/{id}/test` | check a connection; `supported: false` when the connector has no probe |
| `GET/POST /api/v1/outputs`, `PATCH/DELETE /api/v1/outputs/{id}`, `POST …/test`, `GET …/deliveries` | outputs (webhook, Slack, Mattermost, Telegram, S3, SMTP) |
| `GET/POST /api/v1/env-mappings`, `PATCH/DELETE /api/v1/env-mappings/{id}` | environment mappings |
| **Infrastructure** | |
| `GET /api/v1/workers` | worker heartbeats. `live` means it reported within the last minute and its token still works. Each worker carries `agentScope`: `all`, `selected` (its worker profile names the agents) or `none` (its profile is disabled), and `freeSlots`, how many more runs it can take now (absent when the worker does not report its limit). A worker whose profile the caller cannot see is listed without host, token, profile and isolation details, but with `agentScope` |
| `GET /api/v1/worker-tools` | the worker tool catalogue and whether the installer's allowlist (`ORBIT_WORKER_TOOLS`) allows each tool |
| `GET/POST /api/v1/worker-profiles`, `GET/PATCH/DELETE /api/v1/worker-profiles/{id}` | worker profiles |
| `POST /api/v1/worker-profiles/{id}/{enable,disable,token,launch}` | profile lifecycle |
| `POST /api/v1/worker-profiles/{id}/bootstrap` | generated Docker, Compose or Kubernetes manifests; issues one additional worker token for the profile and leaves existing tokens alone. Docker and Compose set `ORBIT_API_URL` to `ORBIT_PUBLIC_BASE_URL` (a loopback host becomes `host.docker.internal`); Kubernetes uses `ORBIT_WORKER_API_URL` |
| `GET /api/v1/worker-profiles/{id}/env-mappings` | environment mappings attached to a profile |
| `GET /api/v1/worker-launches`, `GET/DELETE /api/v1/worker-launches/{id}` | launcher-managed workers (`includeInactive`) |
| `POST /api/v1/worker-launches/{id}/{stop,archive,unarchive}`, `GET …/logs` | stop, archive or restore a launch, read its logs |
| `GET /api/v1/worker-profiles/auth-secrets` | allowed harness auth Secret names (`patterns`) and the ones already bound (`inUse`) |
| `GET/POST /api/v1/worker-tokens`, `DELETE /api/v1/worker-tokens/{id}` | list / issue / revoke scoped worker tokens |
| **Admin** | |
| `GET/POST /api/v1/roles`, `PATCH/DELETE /api/v1/roles/{id}` | custom roles (licensed) |
| `GET/POST /api/v1/teams`, `PATCH/DELETE /api/v1/teams/{id}` | access teams (licensed) |
| `GET /api/v1/teams/{id}/resources` | team access overview: summary and a page of visible resources (licensed) |
| `GET/POST /api/v1/teams/{id}/members`, `DELETE …/members/{user_id}` | access team members (`access_team.member_changed`) |
| `GET /api/v1/team-memberships` | every access-team membership the caller may see (owners and admins: all; others: their own teams' members) |
| `GET/PATCH /api/v1/sharing/{resource}/{id}`, `PATCH /api/v1/sharing/{resource}/bulk` | owner and visibility of a resource (licensed) |
| `POST /api/v1/{agents,skills,connections,providers,worker-profiles,env-mappings,agent-teams}?visibility=…&ownerTeamId=…` | optional query parameters of a create request: the new resource is stored with this access (licensed, same rules as sharing; any other parameter is refused with 422) |
| `GET/PUT /api/v1/settings/{oidc,harness,approvals,access}` | settings (PUT merges; absent fields are kept); the default harness is one installation-wide setting |
| `GET/PUT /api/v1/settings/change-review` | change review policy: readable by anyone who can read agents, changed by owners |
| `GET /api/v1/license` | installed license, features and limits |
| **A2A** (JSON-RPC, outside `/api/v1`; see [A2A](../guide/a2a.md)) | |
| `GET /a2a/{agents,teams}/{id}/.well-known/agent-card.json` | agent card of a published agent or team (also under `…/{id}/invoke/`) |
| `POST /a2a/{agents,teams}/{id}`, `POST …/{id}/invoke` | A2A JSON-RPC endpoint (`message/send`, `message/stream`, `tasks/*` in A2A 0.3; `SendMessage`, `GetTask` and the other 1.0 names under `A2A-Version: 1.0`) |

Every execution and team-run list accepts `?archived=true|false|all`; the default view
hides archived terminal records.

Execution events can be narrowed in SQL before `limit` with comma-separated `kind`
(`status`, `log`, `tool_call`, `output`, `error`, `metric`) and literal case-insensitive
substrings `tool` (tool/capability/connector/connection identifiers) and `q` (message or
identifiers). These are read-only presentation filters: they never rewrite events or the
SSE stream. Unknown kinds and terms longer than 200 characters return 400.

### Worker API (token-authenticated, `/api/v1/worker/*`)

Used only by workers and the launcher-managed execution plane:
`session`, `heartbeat`, `heartbeat/{worker_id}`, `claim`,
`executions/{id}/{context,running,events,complete,cancel,decision,step-outcome}`,
`executions/{id}/{checks,bound-checks,github-writes,bound-writes,review-evidence}`,
`executions/{id}/artifacts` + `executions/{id}/artifacts/{artifact_id}`,
`approvals` + `approvals/{id}/{wait,consume}`, `connections/{id}`, `audit`, `env`,
`memory/{list,store}`, `runtimes/{id}/instance/{lease,renew,release}` (the
[instance lease](runtime-contract.md#the-instance-lease) of a continuous runtime), and
`intake/batches` with `intake/sources/{id}/{lease,renew,release,checkpoint}` (what a
reader reports, [ADR 0024](../decisions/0024-intake-contract.md#over-the-worker-api); the
opt-in Deployment observer uses them).

`audit` accepts only the tool broker's action names (`orbit_contracts::WORKER_AUDIT_ACTIONS`:
`tool.call.executed`, `tool.call.failed`, `tool.call.approval_requested`,
`tool.call.approved`, `tool.call.denied`) and answers `422` for any other, so a worker
cannot write entries that look like user or platform actions.

These routes are a private protocol between the API and its workers. They are left out of
the OpenAPI document on purpose and may change between releases.

### Not implemented yet

- Inbound webhooks (`POST /api/v1/webhooks/{trigger_id}`) — planned with HMAC verification.
- `GET /api/v1/harnesses/{kind}`.

## SSE stream

```
event: execution.event
id: 42
data: {"seq":42,"kind":"log","level":"info","message":"…","ts":"…"}
```

| Event | Meaning |
|---|---|
| `snapshot` | sent first: the execution's current status |
| `execution.event` | one stored event; `id` is its sequence number |
| `done` | the execution reached a terminal state; the stream then closes |
| `error` | the stream could not read the execution; the client should reconnect |
| `shutdown` | the API is stopping; the client should reconnect |

The stream replays stored events with `seq` greater than `Last-Event-ID` (or the
`afterSeq` query parameter), then polls for new rows every 700 ms and sends a keep-alive
comment every 15 seconds.

## Auth model

- Dev mode (`ORBIT_AUTH_MODE=dev`): a seeded developer user/organization. Requests with
  no token are accepted only when `ORBIT_DEV_AUTH_ALLOW_ANONYMOUS=true`; the web
  container injects the dev token server-side. Dev mode is rejected outright when
  `ORBIT_ENV=production`.
- OIDC mode (`ORBIT_AUTH_MODE=oidc`): the web app runs Authorization Code + PKCE against
  the configured provider (`GET /api/v1/auth/oidc/config`, `POST /api/v1/auth/oidc/token`);
  ORBIT validates bearer JWTs against the provider JWKS and maps `(iss, sub)` to a user,
  optionally auto-provisioning.
- API tokens (`orbit_sk_…`): hashed with SHA-256 in `api_tokens`, scoped and revocable.
  Worker tokens (`orbit_wk_…`) are separate: scoped to harnesses/agents and never grant
  control-plane permissions.
- All authorization checks live in `orbit-security` and the handlers, never in prompts.
