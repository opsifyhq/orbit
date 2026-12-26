# Provider & Connector Contracts

## Part A — Model providers

Source: `crates/orbit-contracts/src/provider.rs`. Providers are stored separately from
harnesses because a harness may manage its own models, or consume an ORBIT-configured
endpoint.

### Kinds

| Kind | Use |
|---|---|
| `openai_compatible` | vLLM, LiteLLM, APISIX/AI gateway, OpenRouter-style, any `/v1` endpoint |
| `anthropic` | Anthropic's native Messages API (`ModelProtocol::AnthropicMessages`) |
| `harness_managed` | harness owns auth/inventory (OpenCode Go, Claude Code subscription, Pi) |

The database check `providers_kind_check` must list every kind; migration 0054 added
`anthropic`, and an API test saves one provider of each kind.

OpenCode Go is **not** a harness and not a generic provider: it is represented as a
`harness_managed` provider whose credential is stored in `secret_ref` and handed to the
OpenCode adapter. Provider names and model inventories are never hardcoded in the UI or
domain; both are discovered from the provider registry.

### `openai_compatible` configuration

Config documents use camelCase keys and reject unknown fields (`deny_unknown_fields`).

```jsonc
{
  "baseUrl": "https://gateway.example.com/v1",   // http(s), no trailing slash
  "model": "qwen3-coder",
  "secretRef": "provider/9f0c…",                 // never returned by the API
  "headers": { "X-Tenant": "orbit" },            // optional, non-secret custom headers
  "requestParams": { "temperature": 0.2 },       // optional; stored, no harness gets it yet
  "contextWindow": 131072,
  "maxOutputTokens": 16384,
  "compat": {                                    // stored; a run does not use it yet
    "chatCompletions": true,
    "responsesApi": false,
    "tools": true,
    "streaming": true,
    "jsonMode": false,
    "vision": false,
    "embeddings": false,
    "modelsEndpoint": true
  },
  "settings": { "models": ["qwen3-coder"] }       // optional, ORBIT metadata (see below)
}
```

`headers` refuses credential header names (the names exports redact, such as
`Authorization`, `X-Api-Key`, `api-key`, `Proxy-Authorization`, `Cookie` or
`X-Auth-Token`, and names ending in `key` or `auth`, such as `Ocp-Apim-Subscription-Key`
or `Helicone-Auth`, but not idempotency or cache keys such as `Idempotency-Key`) and any
value that looks like a key. An update may keep such a header that is stored with the
same value, so a provider saved before its name was refused can still be saved. The
provider's credential is sent only as `Authorization: Bearer` (`x-api-key` for
`anthropic`): a gateway that wants it under another header name cannot be configured yet. `requestParams` refuses, at any
depth, a parameter that exports redact: a credential-like name whose value is not a flag
or the token ids of a known parameter (`max_tokens`, `skip_special_tokens` and
`stop_token_ids` pass; `"password": 12345678` does not), and any value that looks like
a key. Configure the key as the provider's credential instead. For `openai_compatible` and `anthropic`, `baseUrl` must be an
`http(s)` URL with a host and without `user:key@`, a query string or a fragment.

### `anthropic` configuration

```jsonc
{
  "baseUrl": "https://api.anthropic.com/v1",   // optional, this is the default
  "model": "claude-…",
  "secretRef": "provider/9f0c…",
  "contextWindow": 200000,
  "maxOutputTokens": 8192,
  "settings": { "models": ["claude-…"] }   // optional, ORBIT metadata (see below)
}
```

### `harness_managed` configuration

```jsonc
{
  "harness": "opencode",         // required: the harness that owns the provider
  "provider": "opencode-go",     // provider name as the harness knows it, not validated
  "model": "…",
  "secretRef": "provider/9f0c…",
  "settings": {}
}
```

`settings` is ORBIT metadata that is never sent to the endpoint or the harness. Every
kind accepts it; `settings.models` is the model catalog that agent and worker model pickers
offer. **Test** on a saved provider writes the discovered models there, and the provider
form edits it.

Capabilities are **explicit**: adapters must not assume every OpenAI-compatible endpoint
supports tools, streaming, JSON mode or `/models`. Unsupported features degrade
predictably and are visible in the UI.

### Resolution

The worker resolves a provider into `ResolvedModel` for the adapter, which includes the
endpoint, model id, custom headers, params and a short-lived `SecretLease`. Credentials
are decrypted only in memory and injected into harness processes through env vars or
tmpfs files; they are never written to logs, execution events or the frontend.

## Part B — Connectors

Source: `crates/orbit-contracts/src/connector.rs` (manifest and capability DTOs and the
shared policy decision), manifests in `crates/orbit-api/src/connectors.rs`, execution-plane
clients in `services/worker/src/{github,gitlab,x,s3}.rs`, `crates/orbit-kubernetes` and
`crates/orbit-exchange`.

### Concepts

- **Connector**: versioned integration manifest with auth methods and capability catalog.
- **Connection**: authorized account in an organization (`credential_ref`, scopes,
  status, expiry).
- **Capability**: `resource.action` with an effect:
  - `read` — safe to call at autonomy level 1+ (Observe)
  - `write` — mutating, requires level 3 (prepare/approval) or 4 with allowlist
  - `external_side_effect` — sends messages, creates MRs, spends money; always
    auditable and approval-gated below level 4

### Manifest

```jsonc
{
  "slug": "gitlab",
  "name": "GitLab",
  "version": "0.1.0",
  "auth": ["oauth2", "api_token"],
  "webhooks": false,
  "capabilities": [
    { "id": "issues.list", "effect": "read" },
    { "id": "issues.create", "effect": "write" },
    { "id": "pipelines.status", "effect": "read" }
  ]
}
```

### Invocation contract (proposed)

This trait is a proposed contract for third-party connectors. It is not in the code yet.

```rust
#[async_trait]
pub trait Connector: Send + Sync {
    fn manifest(&self) -> &ConnectorManifest;
    async fn validate_connection(&self, context: &ConnectorContext) -> Result<(), ConnectorError>;
    async fn invoke(&self, context: ConnectorContext, call: CapabilityCall)
        -> Result<CapabilityResult, ConnectorError>;
    async fn verify_webhook(&self, headers: &http::HeaderMap, body: &[u8],
        secret: Option<&SecretLease>) -> Result<Option<ConnectorEvent>, ConnectorError>;
}
```

**Current implementation note:** the built-in connectors are served by the worker's
policy-enforcing tool broker (`services/worker/src/broker.rs`), which calls each
connector's client directly; nothing implements the `Connector` trait. X `posts.search`
read hydration is a separate pre-execution step; X `posts.create` is a broker tool.

In the proposed design, `ConnectorContext` contains only platform-approved grants and the
connector SDK enforces that `call.capability` is in the grant list before executing. MCP servers are one
transport option (`mcp` capability provider), not the only connector mechanism.

### What a failed call says

A connector client returns `CallError`: a message and a `CallOutcome`. The broker puts the
outcome on the `tool_call` event of the failed call:

| `data` field | On | Meaning |
|---|---|---|
| `callOutcome` | failed calls | `not_applied`: refused before it was sent, or answered with a 4xx. `unknown`: a write that was sent and got no usable answer (a timeout, a dropped connection, a 5xx, or an answer that does not confirm it). A failed read is always `not_applied` |
| `callHash` | failed and executed calls | the tool and its whole arguments; a later call with the same hash is the same call tried again |
| `approvalId` | failed and executed calls | the approval that allowed the call, or null |
| `approvalRefused` | failed calls | `true` when the call ended because its approval was not given |
| `connectionId` | failed calls | the connection the call used |
| `credentialRefused` | failed calls | `true` when the service answered 401. The API then sets the last check of that connection to failed, if the run was given the connection and nobody changed or checked it since the run started |

`not_applied` needs proof. A client that is not sure says `unknown`, and nothing repeats
such a write. A message without an outcome converts to `not_applied`, so a client may use
`?` on a plain message only before it sends a write.

The API also keeps what each call was aimed at (`call_target`: a repository with its issue or
merge request number, a bucket and key, a namespace and name) on the execution, up to 50 per
run, so the executions list finds the run by it.

When the API stores the event it sets `actionUnknown` on the execution and `callOutcome` on
the approval. When the run ends, `not_applied` counts towards `actionNotDone` unless the
same call worked later. Events without `callOutcome` come from an older worker: they are
kept as they are and count towards neither.

### Implemented scope

- **Manifests** seeded for `mock`, `telegram`, `exchange`, `github`, `gitlab`,
  `kubernetes`, `s3`, `x`, `webhook` (see the table below).
- **Connections** stored with encrypted credentials; create / list / update / delete.
  The API never returns the credential (`hasCredential` only).
- **GitHub** through the tool broker (reads and approval-gated writes). Commit, push and
  pull request creation ran once against a live repository
  ([record](../development/github-smoke.md)); the other writes still need that.
- **GitLab** through the tool broker.
- **Kubernetes** through the tool broker: inspection and controlled recovery (restart a deployment, delete a pod) using a ServiceAccount
  token or a static kubeconfig (client in `crates/orbit-kubernetes`; see
  [the Kubernetes connector guide](../guide/kubernetes-connector.md)).
- **S3** through the tool broker: objects in Amazon S3 or RustFS (client in
  `crates/orbit-s3`).
- **Exchange** through the tool broker: mail on an on-premises Exchange server over EWS
  (client in `crates/orbit-exchange`; see
  [the Exchange connector guide](../guide/exchange-connector.md)).
- **X read hydration**: before an execution, the worker resolves `x` bindings with the
  `posts.search` capability, loads the connection's bearer token, calls
  `GET /2/tweets/search/recent`, and injects up to 10 posts into the harness input as
  `externalContext` with `provenance.trusted=false`. The query comes from
  `payload.query`, then `connection.config.query`; without either, hydration is skipped
  (the task text is never sent to X). The search is evaluated like a broker call: the
  capability allowlist, autonomy and the organisation's tool policy rules apply, a deny
  or require-approval decision skips hydration (a run cannot wait for approval before it
  starts), and each search is recorded as a `tool_call` event. App-only bearer tokens are
  sufficient for this read.
- **X posting**: `posts.create` is the tool `x_posts_create`, served only for `x` bindings.
  It calls `POST /2/tweets` with the connection credential as a user-context bearer token,
  accepts `text` plus `replyTo` / `reply.in_reply_to_tweet_id`, and has the
  `external_side_effect` effect so autonomy and approvals apply. 401/403 returns an
  actionable `user-context`/`tweet.write` error. See [the X connector guide](../guide/x-connector.md).
- **Repository tools** (`repo.checkout`, `repo.commit`, `repo.push`) run in the worker
  over a per-execution workspace; git credentials are injected through `GIT_ASKPASS` in
  the child process only, and only for `repo.checkout` and `repo.push` (a commit is
  local and gets no token). The workspace's `.git/config` is agent-writable, so
  `repo.push` does not run there: it runs in a new, empty repository that only borrows the
  workspace's objects, and pushes one commit to the URL built from the connection
  (`cloneBaseUrl`, else the origin of `baseUrl`) and the checked-out repository, re-checked
  against `allowedRepositories` / `allowedProjects`. Submodules are never pushed. The
  credential is only given to the host and port of that URL, over the same scheme or
  `https`, so a server that redirects git to another host gets no push and no token.
  Git refuses to run when the repository config sets `url.*` (rewrites) or `http.*`
  (proxy, TLS, extra headers) keys.
- **Several connectors**: every supported binding of the agent (and of its team)
  contributes its tools. When a connector is bound more than once, every such binding needs
  a unique `alias`, which becomes part of its tool names (`kubernetes_prod_pods_list`); a
  definition without them is refused. A binding without agent tools (X `posts.search`, which
  hydrates the prompt instead) does not count.
- **Capability enforcement**: the broker evaluates `evaluate_capability` (autonomy ×
  effect × grant) before every call; writes below L4 create approvals.

### Connector status and capabilities

Capability lists are taken from `builtin_manifests()` in
`crates/orbit-api/src/connectors.rs`. The tool broker serves `github`, `gitlab`,
`kubernetes`, `x`, `s3`, `exchange` and `mock` bindings (`BROKER_CONNECTORS` in
`crates/orbit-contracts/src/worker.rs`, used by `services/worker/src/broker.rs`); X only exposes
`posts.create` as a tool because `posts.search` stays pre-execution hydration. The `mock`
connector is the demo's local target: its client (`services/worker/src/mock_notes.rs`)
keeps a list of notes in the worker's memory, per connection, and talks to nothing. Every
connection starts with the same three notes, a created note stays until that worker
process ends, and a list holds at most 100 notes. A
manifest-only connector can be selected and given a connection, but no code invokes its
capabilities.

| Connector | Status | Auth | Capabilities (effect) |
|---|---|---|---|
| `github` | invokable through the broker | `api_token` | read: `issues.list`, `issues.get`, `pulls.list`, `pulls.get`, `checks.list`, `repo.checkout`; write: `issues.comment`, `issues.create`, `issues.update`, `pulls.create`, `repo.commit`; external side effect: `repo.push`, `repo.deliver` |
| `gitlab` | invokable through the broker | `oauth2`, `api_token` (API token implemented) | read: `projects.list`, `group_issues.list`, `boards.list`, `issues.list`, `issues.get`, `merge_requests.list`, `merge_requests.get`, `pipelines.status`, `repo.checkout`; write: `issues.create`, `issues.update`, `issues.comment`, `merge_requests.comment`, `repo.commit`; external side effect: `merge_requests.create`, `merge_requests.approve`, `merge_requests.merge`, `repo.push`, `repo.deliver` |
| `kubernetes` | invokable through the broker | `api_token` | read: `namespaces.list`, `deployments.inventory`, `workloads.inventory`, `pods.list`, `pods.get`, `pods.revision_signals`, `pods.log_signals`, `pods.logs`, `deployments.list`, `deployments.get`, `statefulsets.list`, `statefulsets.get`, `configmaps.list`, `configmaps.get`, `roles.list`, `roles.get`, `rolebindings.list`, `rolebindings.get`, `secrets.list`, `secrets.get`, `events.list`; external side effects: `deployments.restart`, `pods.delete` |
| `exchange` | invokable through the broker | `basic` (Basic or NTLM, set by `config.authMode`) | read: `mail.search`, `mail.get`, `mail.attachments.get`; write: `mail.mark_read`, `mail.move`; external side effects: `mail.send`, `mail.reply`, `mail.forward` |
| `s3` | invokable through the broker; Amazon S3 and RustFS | `api_token` (access-key JSON) | read: `buckets.list`, `objects.list`, `objects.get`; write: `objects.copy`; external side effects: `objects.put`, `objects.delete` |
| `x` | read hydration + broker posting | `oauth2`, `api_token` (user-context token required for writes) | read: `posts.search`; external side effect: `posts.create` |
| `mock` | invokable through the broker; notes in the worker's memory, no service | none | read: `notes.list`; write: `notes.create` |
| `telegram` | manifest only | `api_token` | read: `messages.list`; external side effect: `messages.send` |
| `webhook` | manifest only | `hmac_webhook`, `none` | external side effect: `request.send` |

### Interrupted GitHub writes

Before a brokered push or PR creation the worker waits for PostgreSQL to record
a tool event with a fresh write ID. The API serializes starts across a team run
(or a standalone execution). An unmatched start prevents another such write.
A successful response gets a matching confirmation. A failed queue run after
either operation requires human inspection, even with retry attempts left.
For `pulls.create`, the worker may add `pullUrl` to the confirmation. It accepts
only the response's exact HTML URL on the connection's instance (github.com, or the
GitHub Enterprise Server host of a `.../api/v3` base) for the requested repository
and returned PR number. The queue checks the instance of the work source's
connection and the repository again before publishing it.
Older confirmations remain valid without a link. No summary text is trusted as
evidence of a GitHub write.

This guard covers broker calls only. A new manual run has a new scope.

### Reviewed Git writes

The broker commits the reviewed tree with its expected parent and updates the
named ref conditionally. It pushes the full reviewed SHA. PostgreSQL records when
an approval was used, once.

Push review requires a local remote-tracking ref for the branch the checkout was
cloned from: a team repository's own `branch`, the run's branch when the run has no
repository list, else the remote's default branch as the clone recorded it
(`origin/HEAD`), else `main`. A pull request without a `base` targets that branch. A
pull request requires permission to read the head and base on the same GitHub
repository.

GitHub accepts mutable branch names when creating a pull request. The worker checks
both revisions immediately before submission and checks the response. A server-side
race can still create an unexpected pull request. A mismatch is an unconfirmed write
and requires remote inspection. This flow does no automatic retry or cleanup.

### Repository and resource scope

Connection allowlists are enforced by the worker clients before any request:

| Connector | Allowlist | Empty list |
|---|---|---|
| `github` | `allowedRepositories` (owner/repo); `checks.list` `ref` must be a valid git ref (no `..`, `?`, `#`, `%`, leading or trailing `/`), and list `state` must be `open`, `closed` or `all` | any repository the token can reach |
| `gitlab` | `allowedProjects` for project tools and `projects.list` results; group tools accept only `groupId` and `allowedGroups` | `allowedProjects`: any project; groups: refused unless `groupId` is set |
| `kubernetes` | `namespaces`, `allowedResources` (`*` for all) | `namespaces`: only `defaultNamespace`; `allowedResources`: every tool refused |
| `s3` | `allowedBuckets` (exact names, `*` for all; `buckets.list` returns only allowed buckets, `objects.copy` checks both sides); `keyPrefix` for object keys and list prefixes; `maxObjectBytes` caps a get or put (default 10 MiB, 1 KiB to 100 MiB) | `allowedBuckets`: every operation refused; `keyPrefix`: any key |
| `exchange` | `allowedFolders` for `mail.search` and the target folder of `mail.move`; `allowedRecipients` (exact address, `*@domain` or `*`) for every recipient of `mail.send`, `mail.reply` and `mail.forward`; `maxResults` and `maxAttachmentBytes`. `mail.get`, `mail.reply`, `mail.forward`, `mail.mark_read` and `mail.move` act only on messages in `allowedFolders`; `mail.attachments.get` is not bound to a folder yet | `allowedFolders`: `inbox` only; `allowedRecipients`: every send refused |

The Kubernetes client replaces container `env[].value` and the
`kubectl.kubernetes.io/last-applied-configuration` annotation with `[redacted]` in pod and
deployment results; `valueFrom` references are kept.

`repo.checkout` is performed by the worker before the harness starts and is not exposed
as a model tool. Outbound result delivery uses Outputs (`/api/v1/outputs`), not the
`webhook` connector.

Not yet implemented: Telegram `messages.send` invocation, OAuth flows, webhook
verification, and a third-party connector SDK. X posting is implemented and covered by
mock-server tests; the live X check is opt-in because it publishes a real post.

## GitHub run preview

The run dialogs estimate GitHub permissions using the same connection-scoped
capability and policy decision as the broker. The estimate uses empty arguments.
The worker repeats the check with the actual arguments and current dispatch context.
Automatic placement leaves CLI exposure unknown. A profile simulation does not pin
placement. Direct CLI credentials can bypass broker approvals and audit. Disable
GitHub CLI credentials on the worker profile to keep writes brokered.

### Guided issue lookup

A manual mock run can pass `payload.githubIssueLookup` with `connectionId`,
`owner`, `repo` and a positive `number`. The worker requires an Observe agent
with a single GitHub issues.get binding and a matching grant. It checks the
actual arguments against the tool rules and refuses approval-required reads.
Only the fixed GET is performed. The worker returns title, state, number,
repository and comment count in `output.githubIssue`. No model interprets the
issue and the result does not include issue bodies or credentials.
