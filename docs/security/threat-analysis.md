# Threat Analysis — ORBIT

## Scope

This document covers the threat model for ORBIT as a self-hosted control plane for AI
agents. It identifies assets, threat actors, attack vectors, the mitigations that exist in
the code today and the risks that remain. Each mitigation names where it is implemented;
anything the platform does not do is listed under "Residual risks".

## Assets

| Asset | Location | Sensitivity |
|---|---|---|
| Provider credentials (API keys) | PostgreSQL (encrypted at rest) | Critical |
| Connection credentials (GitHub/GitLab tokens) | PostgreSQL (encrypted at rest) | Critical |
| Worker profile environment values | PostgreSQL | High |
| Worker tokens | PostgreSQL (hashed) | High |
| Agent definitions | PostgreSQL | Medium |
| Execution history (input/output) | PostgreSQL | Medium |
| Audit logs | PostgreSQL | Medium |
| Master key (`ORBIT_MASTER_KEY`) | Environment variable | Critical |
| Worker tokens (plaintext) | Worker process environment, per-launch Secret | High |

## Threat actors

1. **External attacker**: no credentials, network access only.
2. **Malicious agent**: compromised agent definition or prompt injection.
3. **Insider threat**: authenticated user with excessive permissions.
4. **Supply chain**: compromised dependency or container image.

## Attack vectors and mitigations

### 1. Credential theft

**Vector:** an attacker extracts provider or connection credentials from the database,
the API or the cluster.

**Mitigations:**

- Credentials are encrypted at rest (AES-256-GCM through `SecretCipher`).
- The master key is required to decrypt and lives in the environment, not in the
  database. In production the API refuses to start with the published development key.
- The API never returns plaintext credentials (`SecretLease` refuses serialization).
- Worker profile `env` is write-only: responses list variable names with `hasValue`,
  never the values. On update a string sets a value, `null` keeps the stored one and an
  omitted name is removed.
- Worker tokens are hashed; only the hash is stored.
- A launched worker receives its token and profile environment through a per-launch
  Kubernetes Secret (`secretKeyRef`), or a 0600 `--env-file` for Docker, never in a
  Pod spec or command line. The Secret is owned by the workload and deleted with it.
- A profile's `authSecretName` must match the installer's allowlist
  (`ORBIT_WORKER_AUTH_SECRETS`, Helm `launcher.authSecrets`), checked by the API on
  save and again by the launcher, so a profile editor cannot mount ORBIT's own Secrets.
  Binding a new auth Secret to a profile needs `settings:write` and the owner or admin
  role, so in practice an Owner (the built-in Admin lacks `settings:write`); other editors
  may only keep, clear or reuse a Secret already bound to a profile they manage, so one
  team cannot mount another team's harness credentials.
- The launcher's Role cannot be scoped by name, so admission policies
  (`launcher.admissionPolicy.enabled`, Kubernetes 1.30+) limit its ServiceAccount to
  `orbit-worker-<launch>` workloads and Opaque `-env` Secrets, and refuse pods that
  reference platform Secrets, use volumes other than `emptyDir` and allowed Secrets, carry
  the labels of another ORBIT component, or use host namespaces or privileged containers.
  A leaked launcher token is therefore not the master key.
- Docker-launched and dispatched containers drop all capabilities, set
  `no-new-privileges`, a PID limit and the non-root `orbit` user, like Kubernetes worker
  pods, and get `host.docker.internal` only when their API URL needs it.
- `/readyz` logs dependency errors instead of returning them.

### 2. Prompt injection

**Vector:** malicious content in issues or emails makes the agent perform unintended
actions.

**Mitigations:**

- Autonomy is platform-enforced (`evaluate_capability`), not prompt-based.
- Capability allowlists are enforced by the tool broker, not the harness.
- Trusted instructions travel separately from run input and external content, and the
  default agent prompts tell the model to treat retrieved content as untrusted data
  (this is guidance to the model, not an enforcement point).
- Write actions require approval at autonomy L3 and are auto-approved only at L4. A team
  run's `autoApprove` never raises the level and needs `approvals:decide`.
- Tool policy layer: rules are additive restrictions. A rule `allow` cannot weaken a
  platform `require_approval` or `deny`, so a prompt-injected agent cannot grant itself a
  capability. Paths are lexically normalised before matching so `../` cannot bypass a
  `secrets/**` rule, and command rules use regexes validated at write time. Native tools
  with no matching rule follow the platform decision (L1/L2 deny writes, L3 requires
  approval, L4 allows allowlisted actions), with one exception: in a Claude Code run, a
  native tool ORBIT does not know needs approval where the platform would allow it, until
  an `allow` rule that names the tool matches it. Rule management requires
  `settings:write` and is audited.
- Policy loading fails closed: a tool policy that cannot be loaded stops the run, an
  unparseable rule denies instead of being skipped, `deny` and `require_approval` rules
  match even when no path can be extracted, and an unknown capability gets no grant.

### 3. Agent privilege escalation

**Vector:** an agent tries to use capabilities it was not granted.

**Mitigations:**

- The tool broker enforces capability allowlists per execution.
- `evaluate_capability()` checks the autonomy level, approval mode and grants.
- Agent definitions can only be changed through the user API, which needs
  `agents:write` and object-level access. A worker token reaches only the
  `/api/v1/worker/*` routes.
- Worker tokens are scoped to harness kinds and, optionally, to a worker profile.
- Approval decisions are bound to the execution, expire with it and default to deny on
  timeout.
- Work under a completion policy is given only to a worker that keeps the code host's
  credential out of the agent's reach (`broker_only_writes`, #703): the worker reports
  tokens in its environment and stored logins, Git credentials and SSH keys in its
  home, and a worker that found one, or whose profile hands `gh` or `glab` a token,
  does not get the work. A team variable that would carry the credential refuses the
  run. A read-only policy is offered no write by the broker. See
  [ADR 0020](../decisions/0020-shared-delivery-contracts.md#broker-only-access-703).

### 4. Data exfiltration via agent

**Vector:** an agent reads sensitive data and sends it to an external service.

**Mitigations:**

- Connectors are allowlisted per agent binding.
- External side effects require approval at L3.
- The broker records every brokered tool call: the audit log keeps the capability, the
  decision and the approval id, and the execution event stream keeps the arguments
  (truncated to 4,000 characters) and the result (truncated to 8,000 characters).
- Execution output is stored but not automatically shared.

### 5. Container escape and workspace tampering (worker)

**Vector:** a compromised agent escapes the worker container or writes outside its
workspace.

**Mitigations:**

- Workers run as non-root (uid 10001) with all capabilities dropped and privilege
  escalation disabled.
- Per-execution isolation: Kubernetes Jobs, or a Docker container per execution.
- Workers have no database access (token-only API) and launched pods do not mount a
  Kubernetes service account token.
- Workspace paths (`workspaceSubdir`, `sessionDir`) are relative and confined to the
  execution workspace. Files the platform writes into a workspace (skills, subagent
  files) are never written through a symlink that the cloned repository shipped.
- Cancel and timeout stop the harness's whole process group (SIGTERM, then SIGKILL after
  a grace period), so nothing outlives a run.
- Worker-side git (`repo.checkout`, `commit`, `push`) runs through one builder that
  clears the environment to an allowlist (no `ORBIT_WORKER_TOKEN` or `ORBIT_API_URL`),
  disables system and global git config, overrides hooks, fsmonitor, ssh command and
  external diff, uses `--no-verify`, and refuses to run when the workspace's git config
  defines filter, textconv, merge-driver, credential, include or other program-executing
  entries (#195). Before files are staged, repositories nested in the workspace are held
  to the same rule. A push runs in a separate, empty repository that reads only the
  workspace's objects, and the credential is given to the connection's own host and port
  only.
- CPU and memory limits are applied from the worker profile.

### 6. Server-side request forgery (outbound URLs)

**Vector:** a user with write access to providers, connections, outputs or work sources
points ORBIT at an internal address (cloud metadata, loopback, a management interface),
or at a host they control to collect the stored credential.

**Mitigations:**

`crates/orbit-security/src/http.rs` provides `check_outbound_url` (literal hosts and
resolved addresses) and a DNS-guarded HTTP client that applies the same policy to every
lookup and refuses a redirect to another host, to another port of the host (except from http
to https) or from https to http. Every call site that uses a URL from stored or
user-supplied config is listed here with how it is checked:

| Call site | URL source | Checked? |
|---|---|---|
| `probe_endpoint` (`crates/orbit-api/src/handlers/catalog.rs`) | provider `baseUrl` and its models endpoint | Yes, on each probe |
| `probe_connection` / `probe_supported_connection` (`crates/orbit-api/src/handlers/catalog.rs`) | connection `baseUrl` or `url` | Yes, on each test; URL fields are also checked when saved |
| Webhook delivery (`crates/orbit-api/src/handlers/outputs.rs` on save, `crates/orbit-api/src/output_delivery.rs` on delivery) | write-only webhook URL | Yes, on save and on each delivery |
| `send_telegram` (`crates/orbit-api/src/output_delivery.rs`) | `api.telegram.org`, or `ORBIT_TELEGRAM_API_BASE_URL` set by an operator | Yes, on each send; the token is confined to the URL path |
| Work-source dispatcher (`crates/orbit-api/src/dispatcher.rs`, `crates/orbit-api/src/work_sources.rs`) | connection `baseUrl` | Yes, before each dispatch and before the claim of a cancelled item is released |
| Work-source overlap check (`crates/orbit-api/src/handlers/teams/source_overlap.rs`) | connection `baseUrl` | Yes, before each read |
| Team outcome delivery (`crates/orbit-api/src/team_outcomes.rs`) | connection `baseUrl` | Yes, on each delivery |
| Delivery verification (`crates/orbit-api/src/github_delivery.rs`, `crates/orbit-api/src/gitlab_delivery.rs`) | connection `baseUrl`; for GitLab it must still be the instance the run was bound to | Yes, before each read and on every request of the guarded client. Reads only (`POST` to GitHub's GraphQL endpoint for a query, `GET` to GitLab); the credential goes in a header and is never stored with the result |
| Kubernetes client (`crates/orbit-kubernetes/src/lib.rs`) | API server / kubeconfig `server` | Yes, before each request; only Kubernetes `Status` messages are forwarded, never other response bodies |
| Issue guide of Start work (`services/worker/src/issue_lookup.rs`) | connection `baseUrl` | Yes: the guarded client checks DNS on every request |
| X context hydration (`services/worker/src/connectors.rs`) | connection `baseUrl` | Yes, on each hydration |
| GitHub, GitLab and X broker clients (`services/worker/src/{github,gitlab,x}.rs`, using the client from `services/worker/src/broker.rs`) | connection `baseUrl` | Yes: the guarded client checks DNS on every request; the base URL is also checked when the connection is saved |
| Exchange and S3 connection test (`probe_connection`, `crates/orbit-api/src/handlers/catalog.rs`; clients in `crates/orbit-exchange` and `crates/orbit-s3`) | connection `ewsUrl` or S3 `endpoint` | Yes, before each request, and the guarded client checks DNS on every request |
| Exchange and S3 broker clients (`services/worker/src/broker.rs`, `services/worker/src/s3.rs`) | connection `ewsUrl` or S3 `endpoint` | Yes, before each request, under the worker's outbound policy from its environment, and the guarded client checks DNS on every request |
| One-shot model calls (`call_model`, `crates/orbit-api/src/model_client.rs`), used by the composer and the self-learning optimizer | provider `baseUrl` | Yes, before each call, and the guarded client checks DNS on the request |
| Provider check before a run (`crates/orbit-api/src/handlers/worker_api.rs`) | provider `baseUrl` | In allowlist mode, before each run; the harness makes the model calls itself |
| Tool-call decision model (`crates/orbit-api/src/decision.rs`) | the decision provider's `baseUrl` | Yes, before each call, and the guarded client checks DNS on the request |
| S3 output delivery (`crates/orbit-api/src/output_delivery.rs`, client in `crates/orbit-s3`) | output `endpoint` | Yes, before each request, and the guarded client checks DNS on every request |
| SMTP output delivery (`crates/orbit-api/src/output_delivery.rs`, `crates/orbit-api/src/smtp_output.rs`) | output `host` and `port` | The host is checked before each send, then the mail library resolves it again to connect: the connection is not pinned to the address that was checked, so a DNS answer that changes in between is not caught |
| Worker git clone/push (`services/worker/src/git.rs`) | connection `cloneBaseUrl`, else the origin of `baseUrl`; the public host only when the connection names no instance | Checked when the connection is saved, not again at use time (the request is made by the `git` binary) |

The remaining HTTP callers use operator-supplied internal URLs, not agent-editable
config, and are deliberately outside the outbound policy:

- OIDC discovery (`crates/orbit-api/src/handlers/auth_oidc.rs`) and JWKS fetches
  (`crates/orbit-security/src/auth.rs`) use `client_with_custom_ca` with the issuer/JWKS
  URL from `ORBIT_OIDC_ISSUER` / `ORBIT_OIDC_JWKS_URL`; both are cached and rate-bounded.
- Launcher calls (`crates/orbit-api/src/launches.rs`) use
  `ORBIT_LAUNCHER_URL`; worker → API calls (`services/worker/src/client.rs`) use
  `ORBIT_API_URL`.
- The MCP bridge (`services/worker/src/mcp_broker.rs`)
  calls `ORBIT_BROKER_URL`, which the worker sets to its loopback tool broker.

A stored credential never follows an edited endpoint: changing a provider's base URL or
one of the connection URL fields (`baseUrl`, `cloneBaseUrl`, `url`, `apiServer`, `ewsUrl`,
`endpoint`) requires the credential in the same request. Loopback, link-local,
cloud-metadata, unspecified, multicast and reserved addresses are blocked; metadata addresses can never be allowlisted.

Private ranges (RFC 1918, CGNAT, IPv6 ULA) are allowed by default so self-hosted model
  servers work. `ORBIT_OUTBOUND_ALLOW_PRIVATE=false` blocks them, and
  `ORBIT_OUTBOUND_ALLOWED_HOSTS` lists exceptions (Helm: `outbound.*`, set on the API, the
  launcher and every worker). The launcher and the Docker driver hand these settings to
  the workers they start, and a worker profile cannot set them.

`ORBIT_OUTBOUND_MODE=allowlist` (#707) is for disconnected sites:
- **What passes:** only the listed hosts, in the API and every worker.
- **Refused before use:** a connection or provider that would use another host,
  defaults included, is refused when saved. A platform provider's endpoint is checked
  again before each run.
- **Outside the check:** model calls made by the harness, tools, and git after its URL
  check rest on NetworkPolicy. See
  [Network and trust](../development/disconnected-kubernetes.md#network-and-trust).

### 7. Supply chain compromise

**Vector:** a compromised dependency or container image.

**Mitigations:**

- Rust dependencies are audited with `cargo audit` and Node dependencies with
  `pnpm audit --audit-level=high` in CI; both fail the build.
- A TruffleHog scan fails the build on verified secrets.
- `Cargo.lock` and `pnpm-lock.yaml` pin versions, and third-party GitHub Actions are
  pinned to commit SHAs.
- Multi-stage image builds keep build tools out of the runtime images.
- Release images are published to `ghcr.io/opsifyhq/orbit`.

Release images are scanned with Trivy before a release is published: a fixable CRITICAL
finding blocks it, fixable HIGH findings are reported in the job log, and each image gets an
SBOM. Images are scanned only when they are published (release tags and manual runs with
`push_images`), not on every pull request.

### 8. Unauthorized access to the control plane

**Vector:** an attacker accesses the API without authentication.

**Mitigations:**

- Every API route requires authentication (dev token, API token or OIDC bearer token)
  except `/healthz`, `/readyz`, `/metrics`, `/api/v1/meta`, the two OIDC login endpoints,
  `/docs` and the OpenAPI document. Worker routes use worker tokens. Keep
  `/api/v1/meta` (which reports the licence tier and customer) off untrusted networks if
  that matters to you.
- `/metrics` is unauthenticated by default and reveals operational detail: the version,
  the API's route templates and request rates, execution and worker counts, the licence
  phase, usage and limits. It carries no organization, user, agent or execution
  identifiers, no names and no secrets. The Helm chart's ingress does not route it. To
  restrict it further, set `ORBIT_METRICS_TOKEN` (bearer token, compared as SHA-256
  digests; 401 without it) and/or `ORBIT_METRICS_ADDR` (dedicated listener that serves only
  `/metrics` and `/healthz`; the API port then returns 404 for `/metrics`), and limit the
  port with `networkPolicy.enabled` and `monitoring.allowFrom`. Worker pods (agent code)
  may reach the API port, so with `networkPolicy.enabled` the chart refuses an
  unauthenticated `/metrics` on that port unless `monitoring.allowWorkersOnApiPort=true`;
  the dedicated port is outside worker egress. The API logs a warning at
  start when it runs in production with neither set. The dedicated listener has no rate
  limit, so do not publish it. See
  [Observability](../development/observability.md).
- Dev auth mode is refused when `ORBIT_ENV=production`, and the Helm chart refuses it
  when `platform.environment=production`.
- OIDC mode validates JWTs against the provider's JWKS. Discovery and JWKS fetches are
  cached and refreshed at a bounded rate, so unauthenticated requests cannot be turned
  into a stream of calls to the identity provider.
- Unauthenticated routes are rate limited per client. Behind the web proxy and the
  ingress every request has the same TCP peer, so the limit keys on `X-Forwarded-For`
  only for peers in `ORBIT_TRUSTED_PROXIES` (the chart trusts the private ranges by
  default). A client inside a trusted range can choose its own key; narrow the setting
  to the pod CIDR where clients share those ranges. Buckets are in-memory per API
  process, not shared between replicas: if the web proxy's peer is not trusted, every
  anonymous caller shares one bucket behind it, and the budget is per replica.
- API tokens are hashed and always bounded by their owner's current role. Role edits
  follow a grant ceiling (see [rbac.md](../development/rbac.md)).
- `ORBIT_ALLOW_API_TOKENS=false` disables API tokens entirely.

### 9. Worker impersonation

**Vector:** an attacker uses a stolen worker token to impersonate a worker.

**Mitigations:**

- Worker tokens are scoped to harness kinds and optionally to a worker profile, and can
  be revoked. Tokens issued by the launcher are revoked when the launch stops or fails,
  and a single-execution token is revoked three minutes after its execution ended.
- Worker heartbeats are monitored and stale heartbeat rows are pruned.
- Execution-scoped worker endpoints are bound to the token that claimed the execution
  (`executions.worker_token_id`); other tokens get `404`. Worker heartbeat records are
  owned by the first token that reports them and are scoped to the organization (#139).
- Terminal transitions are enforced in SQL from the domain transition table.
- Agent memory is reachable only through a bound execution and uses that execution's
  agent; entries are capped at 64 KiB.

### 10. Cross-team object access (IDOR)

**Vector:** an authenticated member guesses an object ID and reads or changes another
team's agent, connection, provider, worker profile, trigger, tool policy, output, agent
team, execution or approval.

**Mitigations:**

- Every shareable row carries `owner_user_id`, `owner_team_id` and `visibility`
  (`private | team | org`); legacy rows are `org` in the Default team.
- `AccessScope` is loaded from the caller's role and team memberships. List endpoints
  filter rows; get, update, delete and export use `require_view` or `require_manage`,
  returning `404` for invisible rows so existence is not confirmed.
- Executions, events, SSE streams, cancellation and approvals are checked against the
  parent agent's visibility, not only organization membership.
- Worker claims are constrained to the worker profile's owning team.
- Sharing changes require manage access plus the `resource_permissions` licence feature;
  team writes require `teams`. Both are audited.
- Integration tests create two operator users with API tokens and assert list, get and
  delete isolation.

The matrix for the main resources is in [idor-matrix.md](idor-matrix.md).

## Operational credential boundaries

| Role | Authorized access | Withhold |
|---|---|---|
| Launcher | Create and reconcile the configured Jobs in their namespace | Managed cluster tokens and telemetry or registry reader credentials |
| Observer | Get, list and watch only approved pods, deployments and events | Pod logs, Secrets, exec and writes |
| Log reader | Observer scope plus get on pods/log in approved namespaces | Other namespaces, shell, Secret reads and writes |
| Remediation | Separate connection with only the approved action and resource scope | Launcher authority, unrestricted patch and ambient kubeconfig |

In connected and disconnected installations keep the managed connection behind
the broker. Worker and team environment mappings refuse a Kubernetes connection
credential, including an alias of its stored secret. Use a worker identity without
automatic service account token mounts. Check the actual admitted pod, mounts,
environment, network access and image credentials before granting privileged
work. A private endpoint still requires independent reader authorization.
A user-supplied literal or another copy of a secret cannot be identified by
reference. Keep such profiles outside the verified scope.

## Residual risks

These are known gaps. They are not mitigated by ORBIT today:

- **No per-agent network egress control.** An agent's `spec.resources.network` setting
  blocks execution when it requests restrictions. The chart's NetworkPolicies (`networkPolicy.enabled=true`,
  on in the production example) keep workers away from the database, NATS, the launcher
  and private ranges, but every agent on a worker gets the same public egress. They are
  off in the default values and need a CNI that enforces them.
- **Launched workers have a writable root filesystem.** Chart workloads set
  `readOnlyRootFilesystem: true`, but pods created by the launcher set it to `false`
  (`services/launcher/src/main.rs`). Isolation relies on non-root, dropped capabilities
  and the per-launch pod.
- **Audit log entries for tool calls carry no arguments.** Arguments and results are in
  the execution events, truncated, and subject to the execution's retention.
  New events omit raw broker log, inventory, ConfigMap, event and Secret reads.
  Harness artifact and Kubernetes tool payloads and unnamed tool results are
  suppressed. This cannot remove historic copies or prevent an agent from
  repeating content in generated text.
- **Owners and admins see every resource.** This is intentional (ADR 0011). Team-run
  objects follow their agent team and are not independently shareable (issue #37).
- **Secrets are only as private as the cluster's etcd and the Docker host.** Enable
  encryption at rest for Secrets, and protect access to the Docker socket
  (`docker inspect` shows container environment).
- **Kubernetes `secrets.get` deliberately exposes one Secret to its agent.** The
  execution event log redacts the payload, but the agent can put the value into its output,
  files or another tool call. Grant the capability narrowly, scope the ServiceAccount and
  namespace, and use approvals where the value is sensitive.
- **A claim label is not a lock between organizations or installations.** Inside one
  organization the database decides who owns an issue. Across organizations and
  separate ORBIT installations only the label on the issue does: two of them that read
  an issue in the same moment can both claim it, and anyone who may label issues can
  keep ORBIT from picking one up by adding the claim label. ORBIT never removes a
  claim label it did not confirm writing.
- **A completion comment is recognised by its author, and that author is an account.**
  ORBIT accepts a comment with its hidden marker only from an account it sent the
  comment as (#701), so copying the marker into another comment no longer passes for
  ORBIT's own. Whoever can write as that account, or holds its token, can still post
  such a comment. Give the work source's credential an account of its own. A
  credential whose account the code host does not reveal can write, but after a lost
  answer its comment cannot be attributed and waits for a person.
- **Broker-only access is not a sandbox.** It covers what ORBIT hands a harness and
  what is stored in the worker's home. It does not police the network, so an agent
  that is given a credential another way (a prompt, a skill, a file in the repository)
  can use it, and it does not look for credentials outside the worker's home; work
  under a policy is not refused for either (decided 13 December 2026, #703, see
  [ADR 0020](../decisions/0020-shared-delivery-contracts.md)). It tests whether the
  operating system's keychain, where `gh`, `glab` and some Git helpers keep logins,
  is in reach, and refuses policy work when it is; it does not read what the
  keychain holds. A process running as the worker's user can read the
  worker's environment and memory while it holds a credential. A worker that keeps
  long-running harness instances takes no policy work. Run workers for policy work from the
  container image, one execution per container where the work is sensitive. Work
  without a completion policy is not covered at all: `allowGh`, `allowGlab` and
  environment mappings hand it tokens as before.
- **The in-memory event bus is not durable.** It is refused in production, where the
  NATS bus is required; PostgreSQL remains the source of truth.

## Recommendations for production

1. Use OIDC authentication, not dev mode, and set `platform.environment=production`.
2. Enable `networkPolicy.enabled` on a CNI that enforces it, so only the API reaches the
   launcher, database and NATS and workers reach only DNS, the API and public addresses;
   keep `launcher.admissionPolicy.enabled` on (Kubernetes 1.30+).
3. Use per-execution isolation (Kubernetes Jobs) for untrusted work.
4. Monitor the audit log, and set `platform.auditRetentionDays` to match your policy.
5. Rotate worker tokens periodically; launcher-issued tokens are already per launch.
6. Use a managed database with encryption at rest, and enable TLS for the ingress and
   for the database connection.
7. Set `ORBIT_MASTER_KEY` to a strong, unique value (`openssl rand -base64 32`).
8. Keep `launcher.authSecrets` narrow and `outbound.allowPrivate=false` unless you run
   private model servers.
9. Scan the container images you deploy.
