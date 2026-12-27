# ORBIT Helm chart

Deploys the ORBIT control plane (API + web) and the worker launcher, with optional
bundled PostgreSQL and NATS.

Platform workers run through the launcher: the API mints a scoped worker token per
launch and revokes it on stop, so a normal install needs **no worker token**. Fixed
worker Deployments are opt-in and are only needed when you run a worker outside that
path.

## Prerequisites

- Kubernetes 1.30+ for the default launcher or 1.27+ for the fixed-worker render and `kubectl`
- Helm 3.12+
- A reachable image registry containing the ORBIT images (`imageRegistry`), plus
  `imagePullSecrets` if it is private

## Install

```bash
helm upgrade --install orbit deploy/helm/orbit \
  --namespace orbit --create-namespace \
  --set ingress.host=orbit.example.com \
  --set auth.acknowledgeInsecureDev=true
```

This installs the API, web, launcher and (by default) bundled PostgreSQL and NATS with
dev auth. On first start the API seeds one launchable mock profile
(`Platform worker (mock)`); choose **Launch** on it under **Settings → Workers** and the demo agents can
run. Point `ingress.host` at your ingress address (or add an `/etc/hosts` entry).

`auth.acknowledgeInsecureDev=true` acknowledges the anonymous Owner UI exposed by dev
auth plus ingress; use it only on throwaway local/test clusters. For anything reachable
beyond your LAN, switch to `auth.mode=oidc` as in the Production section below.

Verify:

```bash
kubectl -n orbit get pods,svc,ingress
kubectl -n orbit logs deploy/orbit-api --tail=50
curl http://orbit.example.com/healthz
curl http://orbit.example.com/readyz
```

Custom/external workers (your own cluster, laptop or Docker host) still need a token. The web
app shows one with the command that starts a worker by hand from a worker setup. An Owner can
also issue one without a setup, with `POST /api/v1/worker-tokens`; see
`docs/development/deployment.md`.

## Pages in this folder

| Page | What it covers |
| --- | --- |
| [UPGRADES.md](UPGRADES.md) | Upgrading a release, and going back |
| [RECOVERY.md](RECOVERY.md) | Uninstalling, backing up and restoring |
| [SECRETS.md](SECRETS.md) | The credentials a release needs and how to rotate them |
| [TRUST.md](TRUST.md) | A private certificate authority |
| [INGRESS.md](INGRESS.md) | Browser access and TLS |
| [NETWORK.md](NETWORK.md) | Network policies and how to check them |
| [SECURITY.md](SECURITY.md) | Workload identities and writable paths |
| [DEPENDENCIES.md](DEPENDENCIES.md) | PostgreSQL and the event bus |
| [AVAILABILITY.md](AVAILABILITY.md) | Running more than one replica |
| [PLACEMENT.md](PLACEMENT.md) | Node selection and spreading |
| [MONITORING.md](MONITORING.md) | Metrics and diagnosis |
| [IMAGES.md](IMAGES.md) | Mirroring and verifying images |
| [GITOPS.md](GITOPS.md) | Rendering for a GitOps tool |
| [TESTS.md](TESTS.md) | The release checks |

## Install with namespace permissions

Choose **P5** when you cannot manage cluster resources. Use a pre-created namespace.
The last values file disables the launcher, generated Jobs, launcher RBAC and
admission objects. It also rejects cross-namespace monitoring. For a restricted
installation apply the site equivalents of the offline profile and generated
image overrides before the namespace overlay. Keep network controls, private
trust, OIDC, existing Secrets and digest requirements in place.

```sh
helm upgrade --install orbit "$CHART" --kube-context "$CONTEXT" -n "$NAMESPACE" \
  -f "$SITE_VALUES" -f "$IMAGE_VALUES" -f "$NAMESPACE_VALUES" --wait --timeout 10m
```

Set `NAMESPACE_VALUES` to [values-namespace.yaml](values-namespace.yaml) from the
matching chart. Provision the API first. Issue a scoped worker token, put it in
the corresponding key in the externally managed platform Secret and enable a
fixed worker in the site values. Repeat the command with the same release name.
Keep workload access to other namespaces separate from installation rights.
This path does not require the installer to provision policies, use impersonation
or inspect cluster resources. A release previously owning admission objects needs
a platform-coordinated migration before a restricted account can take over.

## Choose a deployment profile

Matrix v1 applies to the matching chart and application versions in [Chart.yaml](Chart.yaml).
From the repository root run `helm show chart deploy/helm/orbit` to identify the pair
and `node scripts/check-helm-profiles.mjs` to render all five cases. CI uses Helm
3.16.3 and checks that the versions, values files, Kubernetes targets, deployment
names, launcher policy and [inventory IDs](../../offline/bill-of-materials.json)
below still agree. Helm 3.12 is the documented minimum.

<!-- profiles:start -->
| Case | Kubernetes render | Values file | Render-only overrides | Deployments | Inventory |
|---|---|---|---|---|---|
| P1 | 1.30.0 | values.yaml | ingress.enabled=false | api web postgresql nats launcher | I1 I2 I3 I4 F4 |
| P2 | 1.27.0 | values.yaml | ingress.enabled=false,launcher.enabled=false,worker.enabled=true,worker.token=render-only,nats.enabled=false,externalNats.enabled=true,externalNats.url=nats://nats.example.org:4222,mcp.enabled=true | api web postgresql worker mcp | I1 I2 I8 |
| P3 | 1.30.0 | values-prod.example.yaml | - | api web launcher | I5 I6 I7 I8 F1 F3 |
| P4 | 1.30.0 | values-offline.example.yaml | postgresql.password=render-only | api web postgresql nats launcher | I1 I2 I3 I4 I5 I6 I7 I8 F2 |
| P5 | 1.30.0 | values-namespace.yaml | ingress.enabled=false,worker.enabled=true,worker.token=render-only | api web postgresql nats worker | I1 I2 I3 I4 |
<!-- profiles:end -->

These are **render targets**. Kubernetes 1.27 is the lower render target for P2.
For P1, P3 and P4 require Kubernetes 1.30+ with the v1 validating admission API,
permission to install the cluster policies and proof they enforce the launcher's
constraints. On older clusters use fixed workers or arrange equivalent administrator
enforcement before disabling chart admission. Strict digest enforcement has its
own admission guard. A successful render cannot prove an alternate policy works.

- **P5, namespace only.** The row renders a mock fixed worker to check the shape
  of the release. Replace it with the required fixed harness and token. Check
  actual task output. Missing permissions should fail without escalating access.
  P4 by itself assumes platform privileges. Use P5 as the final overlay instead.
- **P1, disposable development.** Use a private namespace, dev auth, no ingress
  and no public routing to the UI. Supply a fresh master key and database password.
  The release creates the bundled services and launcher. Check the seeded mock
  profile can launch. Missing storage leaves claims pending.
- **P2, fixed worker variant.** Same development limits. Provision a real worker
  token before starting the fixed worker. Check its heartbeat and the read-only
  MCP endpoint. Supply a reachable external NATS URL. The render does not
  exercise launcher Jobs or durable delivery.
  A missing or revoked token must never yield a successful task.
- **P3, external services.** Provide reachable PostgreSQL and NATS, migration
  rights, OIDC issuer and callbacks, pre-created credential and TLS Secrets,
  a matching ingress controller and private registry access. Replace example
  URLs and network ranges. Verify sign-in and database readiness. Check failed
  authentication with invalid credentials. Configure worker profiles explicitly.
- **P4, restricted rehearsal.** Prepare the [offline inventory](../../../docs/development/disconnected-kubernetes.md),
  import the selected images and apply the generated digest overrides. Provide
  internal DNS, trusted registry pulls, internal GitLab, inference, OIDC,
  ingress TLS, a CA bundle and approved network destinations. Verify an actual
  Job's expected output and independently check a denied destination. Missing
  trust or images must block the operation without public fallback.

For all cases the operator provides namespace permissions, DNS, registry access
and compatible node images. The release target is linux/amd64. Other architectures
require separate image and runtime evidence. Bundled data needs a default or
explicit ReadWriteOnce storage class. Budget ephemeral workspace for each Job.
P3 and P4 need a CNI enforcing ingress and egress, including IP blocks. The
examples assume nginx ingress and TLS for exposed endpoints. Keep development
credentials off shared networks. Use community functionality or supply a valid
entitlement for licensed features. The chart does not provision external services,
issue certificates or configure node trust.

For a real installation select a row, replace all placeholders and combine its
settings with protected operator overrides. Never reuse the render-only overrides
as credentials. Run against an authorized context and pre-created namespace.

```bash
chart=deploy/helm/orbit
helm upgrade --install orbit "$chart" --kube-context "$CONTEXT" -n "$NAMESPACE" \
  -f "$chart/$PROFILE" -f "$PROTECTED_VALUES" --wait --timeout 10m
kubectl --context "$CONTEXT" -n "$NAMESPACE" get deployments,pods,jobs,pvc
kubectl --context "$CONTEXT" -n "$NAMESPACE" rollout status deployment/orbit-api --timeout=2m
kubectl --context "$CONTEXT" -n "$NAMESPACE" get events --field-selector type=Warning
```

Set `PROFILE` to the values filename. In `PROTECTED_VALUES` include the selected
variant's toggles and any import overrides. Keep diagnostics private. Check
`/readyz` on the API and compare Deployments to the row before verifying a task.
The chart creates selected workloads and their release-scoped resources. Jobs
appear only when requested. Preserve external Secrets and backups separately.

Record **rendered**, **installed**, **fault-tested** and **independently qualified**
as separate observations per version and platform. This table claims rendering
only. #867 tracks real installs, #868 admission, #872 image identity, #873 and
#874 network and trust, #875 Job lifecycle and #883 upgrades. #705 and #710
require site evidence. #679 repeats verification on a frozen candidate. Mixed
replicas, other ingress controllers, optional harness combinations and disconnected
operation remain unqualified by these examples.

## Production

Start from the example and adjust it to your environment:

```bash
helm upgrade --install orbit deploy/helm/orbit -n orbit \
  -f deploy/helm/orbit/values-prod.example.yaml
```

Checklist:

- `platform.environment=production` **and** `auth.mode=oidc` (the API refuses dev auth in
  production).
- `secrets.create=false` with `secrets.existingSecret` containing `database-url`,
  `master-key`, `launcher-token` (when the launcher is enabled), the OIDC client secret,
  and any fixed-worker tokens.
- `externalDatabase.enabled=true` / `externalNats.enabled=true` for managed services.
  The database Secret can be an operator-managed one (see below), so the password does
  not have to appear in values.
- `ingress.tls.enabled=true` with a certificate Secret.
- Node placement (`nodeSelector`, `tolerations`, `affinity`, `topologySpreadConstraints`)
  only with `launcher.enabled=false` and fixed workers: launched Jobs cannot inherit it,
  so the chart refuses any placement setting while the launcher is enabled (as in the
  production example). See [PLACEMENT.md](PLACEMENT.md).

## Upgrade and uninstall

```bash
helm upgrade orbit deploy/helm/orbit -n orbit -f my-values.yaml
helm history orbit -n orbit

# deletes the bundled PostgreSQL and NATS claims with the release; take a backup first
helm uninstall orbit -n orbit
```

**Uninstalling deletes the bundled data.** The claims of the bundled PostgreSQL and NATS
belong to the release and go with it. Read [RECOVERY.md](RECOVERY.md) before you remove a
release whose data you want to keep.

`helm rollback` puts the chart back, not the database: an older API does not start on a
database that newer migrations have changed. [UPGRADES.md](UPGRADES.md) says when a rollback
is safe.

Migrations run automatically when the API starts (`api.autoMigrate`, which sets
`ORBIT_DB_AUTO_MIGRATE`) and are append-only. They take an advisory lock, so several API
replicas are safe.

## Values reference

### Images

`imageRegistry` must include the repository segment (`ghcr.io/opsifyhq/orbit` renders
`ghcr.io/opsifyhq/orbit/orbit-api:<tag>`). Component tags default to the chart
`appVersion`.

| Key | Default | Notes |
|---|---|---|
| `imageRegistry` | `ghcr.io/opsifyhq/orbit` | registry + repository prefix |
| `imagePullPolicy` | `IfNotPresent` | |
| `imagePullSecrets` | `[]` | registry credentials; the first entry is also used for launcher-created pods |
| `api.image` / `api.tag` | `orbit-api` / appVersion | |
| `web.image` / `web.tag` | `orbit-web` / appVersion | |
| `worker.image` / `worker.tag` | `orbit-worker` / appVersion | |
| `opencodeWorker.image` / `.tag` | `orbit-worker-opencode` / appVersion | |
| `piWorker.image` / `.tag` | `orbit-worker-pi` / appVersion | |
| `launcher.image` / `.tag` | `orbit-launcher` / appVersion | |
| `<component>.digest` | `""` | `sha256:...`; pins the image (`<registry>/<image>:<tag>@<digest>`). Also `launcher.tools.digest` |
| `images.requireDigest` | `false` | refuse to render any image without a digest, including `postgresql.image` and `nats.image`; also refuses `platform.seedWorkerProfile` |
| `images.allowedPrefixes` | `[]` | image prefixes the launcher admission policy lets worker pods use; with `requireDigest` it also requires their digest |

The disconnected profile sets all three from the bundle; see
`docs/development/disconnected-kubernetes.md` (#706).

### Control plane

| Key | Default | Notes |
|---|---|---|
| `api.replicas` | `1` | stateless; scale freely |
| `api.port` | `8080` | |
| `api.autoMigrate` | `true` | apply pending database migrations when the API starts |
| `api.podDisruptionBudget.enabled` / `.minAvailable` | `false` / `1` | for two or more API replicas; see [AVAILABILITY.md](AVAILABILITY.md) |
| `web.replicas` | `1` | |
| `web.port` | `3000` | |
| `platform.environment` | `development` | `production` forbids dev auth, the published master key and the default bundled database password. Only this exact word does: any other name is accepted and turns no check on |
| `platform.publicBaseUrl` | `http://orbit.example.com` | used in OIDC redirects |
| `platform.corsOrigins` | `http://orbit.example.com` | |
| `platform.seedDemo` | `true` | demo agents on first start |
| `platform.seedWorkerProfile` | `true` | one launchable mock profile when a launcher is configured |
| `platform.logFormat` | `json` | `text` for local |
| `platform.bodyLimitBytes` | `2097152` | |
| `api.trustedProxies` | private ranges | Proxies whose `X-Forwarded-For` the anonymous rate limit believes; narrow to the pod CIDR when clients connect from private ranges |
| `platform.archiveAfterDays` | `30` | archive terminal runs older than N days; `0` disables |
| `platform.outputDeliveryRetentionDays` | `30` | prune terminal output deliveries older than N days; `0` keeps them |
| `platform.auditRetentionDays` | `0` | delete audit log entries older than N days; `0` (default) keeps forever |
| `platform.artifactRetentionDays` | `0` | remove the content of stored artifacts older than N days; `0` (default) keeps it |

### Database and bus

| Key | Default | Notes |
|---|---|---|
| `postgresql.enabled` | `true` | bundled single-replica PostgreSQL (test clusters) |
| `postgresql.database` / `.user` / `.password` | `orbit` / `orbit` / `orbit` | |
| `postgresql.storage` / `.storageClassName` | `5Gi` / `""` | |
| `postgresql.runAsUser` / `.runAsGroup` / `.fsGroup` | `999` | the user the database runs as and the owner of its data; keep it for an existing volume |
| `externalDatabase.enabled` | `false` | use a managed PostgreSQL instead of the bundled one |
| `externalDatabase.url` | `""` | complete connection URL (ignored when `existingSecret` is set) |
| `externalDatabase.existingSecret` | `""` | operator-managed Secret with the connection fields |
| `externalDatabase.urlKey` | `""` | optional key holding a full URL (CNPG app Secrets include `uri`) |
| `externalDatabase.hostKey` / `.portKey` / `.databaseKey` / `.userKey` / `.passwordKey` | `host` / `port` / `dbname` / `user` / `password` | key mapping for the connection Secret |
| `externalDatabase.sslMode` | `require` | `sslmode` for the composed URL |
| `nats.enabled` | `true` | bundled NATS JetStream |
| `nats.storage` / `.storageClassName` | `2Gi` / `""` | |
| `nats.monitoring.enabled` | `false` | NATS monitoring on port 8222 of the pod, without authentication; never on the Service |
| `nats.runAsUser` / `.runAsGroup` / `.fsGroup` | `1000` | |
| `nats.runAsNonRoot` | `true` | has no effect: NATS always runs as non-root. Kept so that existing values files keep working |
| `externalNats.enabled` | `false` | use an external NATS instead of the bundled one (disable `nats.enabled`) |
| `externalNats.url` | `""` | credential-free `nats://host:port`. With `enabled`, set exactly one of `url` or `existingSecret` |
| `externalNats.existingSecret` / `.urlKey` | `""` / `url` | Secret holding the whole connection URL (credentials included) under `urlKey`; needs `enabled` and a non-empty `urlKey` |
| `secrets.databaseUrl` | `""` | overrides the computed database URL |

### External PostgreSQL (CNPG and other operators)

With `externalDatabase.enabled=true` you can either pass a full URL or point the chart at
a Secret that already holds the connection fields. CloudNativePG application Secrets work
directly:

```yaml
postgresql:
  enabled: false
externalDatabase:
  enabled: true
  existingSecret: orbit-pg-app     # CNPG application Secret in the release namespace
  # Use the pre-composed URL if you prefer:
  # urlKey: uri

# If this Secret only holds the database fields, keep secrets.create=true or provide
# `master-key` (+ `launcher-token`) via secrets.existingSecret.
```

When `urlKey` is empty the API composes the URL from `host`, `port`, `dbname`, `user` and
`password` (percent-encoded), with `externalDatabase.sslMode`. Key names are configurable
via `hostKey`, `portKey`, `databaseKey`, `userKey` and `passwordKey`. The chart then omits
`database-url` from its own Secret.

### Workers

Platform workers are normally launched from profiles (Deployments for live profiles,
Jobs for
single executions). The settings below only apply to fixed Deployments.

| Key | Default | Notes |
|---|---|---|
| `worker.enabled` | `false` | fixed worker Deployment |
| `worker.token` | `""` | required when `worker.enabled=true` |
| `worker.replicas` | `1` | |
| `worker.concurrency` | `4` | concurrent executions per worker |
| `worker.harnesses` | `mock` | comma-separated harness kinds |
| `worker.pollIntervalMs` | `500` | |
| `worker.workspace.sizeLimit` | `1Gi` | |
| `opencodeWorker.enabled` | `false` | fixed OpenCode CLI worker |
| `opencodeWorker.token` | `""` | required when enabled |
| `opencodeWorker.auth.existingSecret` | `""` | Secret with `opencode auth export` output |
| `opencodeWorker.config.existingConfigMap` | `""` | optional `opencode.json` ConfigMap |
| `piWorker.enabled` | `false` | fixed Pi CLI worker |
| `piWorker.token` | `""` | required when enabled |
| `piWorker.auth.existingSecret` | `""` | Secret with the Pi agent directory |
| `opencodeWorker` and `piWorker`: `.replicas` / `.concurrency` / `.harnesses` / `.workspace.sizeLimit` | `1` / `2` / `opencode` or `pi` / `2Gi` | as for `worker` |

### Launcher

| Key | Default | Notes |
|---|---|---|
| `launcher.enabled` | `true` | Launch/Stop/Logs in the UI; default worker path |
| `launcher.token` | `""` | internal API↔launcher token; generated and reused from the release Secret when empty. With `secrets.existingSecret`, put `launcher-token` in that Secret |
| `launcher.authSecrets` | `orbit-opencode-auth*,orbit-pi-auth*` | harness auth Secrets a worker profile may mount (`authSecretName`): exact names or `prefix*`, comma-separated; enforced by the API and the launcher |
| `launcher.imagePullSecret` | `""` | registry secret for launched pods; defaults to the first `imagePullSecrets` entry |
| `launcher.tools.allowed` | `utility` | command-line tools a worker profile may add: tool names, `utility`, `infrastructure`, `all` or `none`, comma-separated |
| `launcher.tools.image` / `.tag` | `orbit-worker-tools` / appVersion | image the launcher copies those tools from |
| `launcher.extraEnv` | `[]` | extra env for the launcher, for example `RUST_LOG` or `ORBIT_LAUNCHER_JOB_DEADLINE_SECONDS` |
| `launcher.admissionPolicy.enabled` | `true` | ValidatingAdmissionPolicies limiting what the launcher ServiceAccount may create (Kubernetes 1.30+, cluster-scoped) |
| `launcher.admissionPolicy.preinstalled` | `false` | the platform team installed these policies; see [Dynamic Jobs with platform-managed launcher safeguards](#dynamic-jobs-with-platform-managed-launcher-safeguards) |
| `maxApprovalWaitSeconds` | `3600` | most time in total that one run may wait for approvals; then further approvals are denied. For launched and fixed workers |
| `approvalWaitSeconds` | `900` | how long one approval request stays open; the total above still limits it |

The launcher gets a namespaced Role: it may create, read and delete Pods, Deployments and
Jobs, read Pod logs, and create and delete Secrets without reading them. The API never
receives cluster credentials. Because RBAC cannot limit `create` by name or content, the chart adds
admission policies so the launcher can create only `orbit-worker-<launch>` workloads and
Opaque `-env` Secrets, and only pods that mount the allowed harness auth Secrets (see
`docs/development/kubernetes-launcher.md`). Set `launcher.token` explicitly (or provide `launcher-token` in
`secrets.existingSecret`) when the rendered chart is committed or diffed by GitOps,
because `helm template` cannot look up the stored token.

### Control-plane MCP server

Optional; see `docs/guide/control-plane-mcp.md`.

| Key | Default | Notes |
|---|---|---|
| `mcp.enabled` | `false` | run `orbit-mcp http` from the API image |
| `mcp.mode` | `read-only` | `operator` adds the tools that start and cancel runs; the scopes of the caller's API token still decide |
| `mcp.replicas` / `.port` | `1` / `8091` | |
| `mcp.ingress` | `false` | route `/mcp` on the chart's ingress host to it |
| `mcp.allowedOrigins` | `""` | browser origins that may call it, comma-separated; any other `Origin` is refused, and native clients send none |
| `mcp.maxOutputBytes` | `65536` | |

### License

| Key | Default | Notes |
|---|---|---|
| `license.existingSecret` | `""` | Secret with the signed license file (airgapped) |
| `license.key` | `license.jwt` | key inside that Secret |
| `license.value` | `""` | inline token for dev/test (not recommended) |

The chart mounts the file at `/etc/orbit-license.jwt` with `subPath`, which Kubernetes does
not refresh in a running pod: restart the API after you replace the license. The status is in
`/api/v1/meta`. No installation ID or outbound call is used.

### Authentication and secrets

| Key | Default | Notes |
|---|---|---|
| `auth.mode` | `dev` | `dev` or `oidc` |
| `auth.acknowledgeInsecureDev` | `false` | allow dev + anonymous + ingress; throwaway clusters only |
| `auth.dev.allowAnonymous` | `true` | omit tokens (dev only) |
| `auth.dev.token` | `orbit-dev-token` | injected server-side by the web proxy |
| `auth.dev.userEmail` / `.userName` / `.orgSlug` / `.orgName` | dev values | seeded identity |
| `auth.oidc.issuer` / `.audience` / `.jwksUrl` | `""` | required in OIDC mode |
| `auth.oidc.clientId` | audience | web login client |
| `auth.oidc.redirectUri` | `<publicBaseUrl>/auth/callback` | |
| `auth.oidc.scopes` | `openid profile email` | |
| `auth.oidc.autoProvision` / `.defaultRole` | `true` / `viewer` | |
| `auth.oidc.roleClaim` | `groups` | IdP claim with group/role values |
| `auth.oidc.emailClaim` | `email` | unique identity claim; use `name` for shared emails |
| `auth.oidc.groupRoles` | `{}` | group → role mapping, e.g. `orbit-admins: admin` |
| `auth.oidc.teamGroups` | `{}` | group → `team-slug:role`, e.g. `platform: platform:member` |
| `auth.oidc.autoCreateTeams` | `false` | create missing access teams for mapped group slugs |
| `auth.oidc.requireMappedGroup` | `false` | deny users whose groups match no role/team mapping |
| `auth.oidc.syncRoles` | `false` | re-evaluate the stored role on every login |
| `auth.oidc.requireVerifiedEmail` | `true` | link a first login to an invited user by email only when the token has `email_verified=true` |
| `secrets.create` / `secrets.existingSecret` | `true` / `""` | bring your own Secret in production |
| `secrets.masterKey` | dev key | base64 32-byte AES key; replace for real deployments |
| `secrets.masterKeySha256` | `""` | fingerprint of the master key; an upgrade with another key is refused ([SECRETS.md](SECRETS.md#protect-the-encryption-key)) |
| `secrets.oidcClientSecret` | `""` | confidential clients only when the chart creates the Secret |
| `vault.enabled` / `.addr` / `.existingSecret` | `false` / `""` / `""` | ORBIT does not read Vault. `enabled` sets `VAULT_ADDR` to `addr` on the API container for a sidecar or tool that expects it; `existingSecret` is kept out of launched worker pods by the launcher admission policy |

With `secrets.existingSecret`, the API reads the optional `oidc-client-secret` key from
that Secret in OIDC mode (no inline `secrets.oidcClientSecret` needed). Fixed workers
likewise read `worker-token`, `opencode-worker-token` or `pi-worker-token` from it when
enabled; the chart only writes tokens into a Secret it creates itself.

OIDC can also be configured at runtime under **Settings → Sign-in**; stored values are
applied on the next API start.

### Networking and reliability

| Key | Default | Notes |
|---|---|---|
| `ingress.enabled` | `true` | |
| `ingress.host` | `orbit.example.com` | |
| `ingress.ingressClassName` | `nginx` | |
| `ingress.tls.enabled` / `.secretName` | `false` / `orbit-tls` | |
| `ingress.annotations` | SSE-friendly nginx, bodies up to 4 MB | keep `proxy-buffering: off`, and `proxy-body-size` above `platform.bodyLimitBytes` |
| `caCertificates.enabled` / `.secretName` / `.key` | `false` / `""` / `ca-bundle.crt` | private CA bundle for every workload |
| `networkPolicy.enabled` | `false` | NetworkPolicies for workers, the database, NATS, the launcher and API egress; needs a CNI that enforces them |
| `networkPolicy.worker.egressCidrs` / `.egressExcept` | every address / private, link-local and shared ranges | where workers may connect, and what is left out of it. Change both together ([NETWORK.md](NETWORK.md)) |
| `networkPolicy.worker.extraEgress` | `[]` | extra worker egress, e.g. a private Git or model server |
| `networkPolicy.api.extraEgress` | `[]` | extra API egress. The chart adds only DNS, the launcher and the bundled database and NATS. List an external database (without it the API does not start), external NATS, the identity provider, webhook targets, code hosts, model providers and other hosts the API calls |
| `networkPolicy.dns.to` | `[]` | peers DNS may go to, e.g. the cluster DNS pods; empty allows port 53 to any address |
| `networkPolicy.launcher.restrictEgress`, `.extraEgress` | `false`, `[]` | egress policy for the launcher: DNS plus the given rules (the Kubernetes API server) |
| `networkPolicy.web.restrictEgress`, `.extraEgress` | `false`, `[]` | egress policy for the web app: DNS, orbit-api plus the given rules (the identity provider) |
| `outbound.mode` | `open` | `allowlist`: only `outbound.allowedHosts` pass in the API and every worker; needs `networkPolicy.enabled`, a non-empty list and no worker rule for every address |
| `outbound.allowPrivate` | `true` | allow private addresses, for example a model server or GitLab of your own |
| `outbound.allowedHosts` | `""` | host names, addresses or ranges, comma-separated: exceptions to the blocked addresses, and the whole list in `allowlist` mode. Metadata addresses are never allowed |
| `namespaceOnly` | `false` | refuse everything that needs cluster permissions; use [values-namespace.yaml](values-namespace.yaml) |
| `releaseTest.enabled` | `false` | render the pod of `helm test` ([TESTS.md](TESTS.md)) |
| `<component>.resources` | per component | requests and limits of `api`, `web`, `worker`, `opencodeWorker`, `piWorker`, `launcher`, `mcp`, `postgresql` and `nats` |
| `serviceAccount.create` / `.name` / `.annotations` | `true` / `""` / `{}` | namespaced, no cluster-admin |
| `podAnnotations` | `{}` | |
| `extraEnv` | `[]` | extra env for the API and the fixed workers |
| `podSecurityContext` / `containerSecurityContext` | non-root, read-only root | |
| `nodeSelector` / `tolerations` / `affinity` / `topologySpreadConstraints` | `{}` / `[]` / `{}` / `[]` | every Deployment, bundled storage included; refused while `launcher.enabled=true` ([PLACEMENT.md](PLACEMENT.md)) |
| `terminationGracePeriodSeconds` | `30` | |
| `nameOverride` / `fullnameOverride` | `""` | start of every object name. A Service name has at most 63 characters, so the chart refuses a name that is too long for the components you enable |

### Monitoring (Prometheus)

The API serves Prometheus metrics at `/metrics`; the ingress never routes it. Metric
catalogue and examples: `docs/development/observability.md`.

| Key | Default | Notes |
|---|---|---|
| `monitoring.annotations` | `false` | `prometheus.io/*` annotations on the API pods and Service; cannot be combined with `monitoring.token` |
| `monitoring.port` | `0` | dedicated metrics port (e.g. `9090`); `0` serves `/metrics` on `api.port`. When set, `api.port` stops serving `/metrics` |
| `monitoring.token.existingSecret` / `.key` | `""` / `token` | Secret (release namespace) with the bearer token scrapers must send |
| `monitoring.serviceMonitor.enabled` | `false` | Prometheus Operator `ServiceMonitor`; needs the `monitoring.coreos.com/v1` CRDs |
| `monitoring.serviceMonitor.namespace` / `.labels` | `""` / `{}` | release namespace by default (required with a token); add the label your Prometheus selects on |
| `monitoring.serviceMonitor.interval` / `.scrapeTimeout` | `30s` / `10s` | |
| `monitoring.serviceMonitor.scheme` / `.tlsConfig` | `http` / `{}` | |
| `monitoring.serviceMonitor.relabelings` / `.metricRelabelings` | `[]` / `[]` | |
| `monitoring.allowWorkersOnApiPort` | `false` | with `networkPolicy.enabled`, the chart refuses `/metrics` on `api.port` without a token, because worker pods can reach that port. Set `monitoring.port` or a token, or `true` to accept the exposure |
| `monitoring.allowFrom` | `[]` | with `networkPolicy.enabled` and `monitoring.port`: peers allowed to reach the metrics port. Empty allows any peer, but with `outbound.mode=allowlist` it allows nobody |

## Troubleshooting

| Symptom | Fix |
|---|---|
| `ImagePullBackOff` | `imageRegistry` must include the repository segment; add `imagePullSecrets` for private registries |
| `worker.token is required` at render time | a fixed worker is enabled without a token: set `worker.token` or drop `worker.enabled=true` |
| API exits with `ORBIT_AUTH_MODE=dev is not allowed in production` | use `platform.environment=development`, or configure OIDC |
| `launcher_unavailable` in the UI | `launcher.enabled=false`, or `launcher-token` missing/mismatched in the Secret |
| Executions stay `queued` | no worker for that harness/placement; launch a profile or check `GET /api/v1/workers` |
| SSE stalls behind a proxy | keep the chart's nginx annotations (`proxy-buffering: off`) |
| Harness auth failures | the auth Secret is missing or stale; recreate it and restart the worker |

## Validate values before an upgrade

Run `helm lint deploy/helm/orbit -f site.yaml` and
`helm template orbit deploy/helm/orbit -f site.yaml --kube-version 1.30.0 >/dev/null`.
Lint alone can downgrade template failures to informational messages. Keep rendered
Secrets and diagnostic output private. Helm merges files left to right, then applies
CLI overrides. Use `--set-string` for string tags and annotation values.

- Start with the new defaults and replay reviewed overrides. Remove obsolete and
  misspelled keys before upgrading. Avoid blindly reusing computed values. Null can
  remove an optional field such as nodeSelector. Use explicit false for switches and
  zero for a shared metrics listener. A separate metrics port must differ from api.port.
- Choose one NATS service. Disable bundled PostgreSQL when selecting externalDatabase.
  With a generated Secret, secrets.databaseUrl overrides the computed bundled address
  but does not stop the bundled server. Disable it explicitly to avoid unused storage.
  For an external database use one URL or Secret reference as described above.
- Either create the platform Secret or reference an existing one. Put worker tokens
  and OIDC credentials in the selected source. An existing license Secret also excludes
  an inline license. Fixed workers and the launcher may coexist, or both can be disabled
  for separately provisioned workers. Each enabled fixed worker needs harnesses and a token.
- Annotation, selector and resource maps accept custom keys. Kubernetes validates native
  scheduling and security objects. Template checks still enforce anonymous ingress,
  digest admission, outbound restrictions and metrics exposure without a schema.

Run `node --test scripts/helm/values.test.mjs` with the v0.42.0 Git tag available.
The values suite targets Helm 3.12.3, 3.16.3 and 4.3.3.

### Dynamic Jobs with platform-managed launcher safeguards

For a new release on Kubernetes 1.30 or later, the platform team can supply
the launcher ServiceAccount, Role, RoleBinding and enforcing admission policies.
Use the same release name, namespace, allowed image prefixes, pinned images,
pull Secret, authentication allowlist, CA, metrics token and ingress TLS
settings on both sides, and apply the policies of a new chart version before
the release that needs them. The
platform team should render the normal launcher profile with chart admission
enabled, extract only the launcher identity, RBAC and six admission resources,
and provision them independently. Keep these resources through workload
cleanup. Never switch an existing release that owns them in place. Helm could
remove its previous safeguards during upgrade.

The namespace installer supplies the same pinned image values and sets
`launcher.enabled=true`, `launcher.admissionPolicy.enabled=false`,
`launcher.admissionPolicy.preinstalled=true`, `images.requireDigest=true`,
`images.allowedPrefixes` to the approved mirror prefixes and
`platform.seedWorkerProfile=false`. Keep `namespaceOnly=false` for this dynamic
mode. The fixed-worker namespace overlay still forbids a launcher. Check the
rendered resource scope and use a namespace-restricted installer identity.

The launcher init container uses its own ServiceAccount to submit server dry
runs of a Job and an empty Secret. It requires valid requests to pass and
specific policy denials for unrelated names, tag-only or foreign images,
mounted worker tokens, the labels of another ORBIT component and volumes other
than `emptyDir` and allowed Secrets. No worker starts from these checks. Missing identity,
incompatible denial messages, quota refusal or missing controls block startup.
Inspect the init container status and its check name. Ask the platform team
to reconcile permissions and protection before retrying. Never turn off digest
checks to make a probe pass.

These checks sample enforcement at startup. They cannot establish continuous
policy enforcement or verify every permission, tenant boundary or network
rule. Platform operators must maintain the full policy, including denial of
Secret reads. Repeat checks after policy changes by rolling the launcher.
