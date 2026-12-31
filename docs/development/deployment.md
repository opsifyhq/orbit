# Deployment (Docker Compose & Kubernetes)

## Images

Releases publish eight images to `ghcr.io/opsifyhq/orbit` for `linux/amd64`. Each release
also attaches the Helm chart (`orbit-<version>.tgz`) and the worker binary
(`orbit-worker-linux-amd64`) to the GitHub release.

| Image | Dockerfile | Notes |
|---|---|---|
| `orbit-api` | `deploy/docker/api.Dockerfile` | Control plane. Multi-stage, non-root, embedded migrations |
| `orbit-web` | `deploy/docker/web.Dockerfile` | Next.js standalone output, non-root |
| `orbit-worker` | `deploy/docker/worker.Dockerfile` | Execution plane with the mock harness; base for the three harness images below |
| `orbit-worker-opencode` | `deploy/docker/worker-opencode.Dockerfile` | `orbit-worker` plus the OpenCode CLI |
| `orbit-worker-pi` | `deploy/docker/worker-pi.Dockerfile` | `orbit-worker` plus Node and the Pi CLI |
| `orbit-worker-claude` | `deploy/docker/worker-claude.Dockerfile` | `orbit-worker` plus Node and Claude Code 2.1.337 |
| `orbit-launcher` | `deploy/docker/launcher.Dockerfile` | Starts worker pods, Jobs or containers for the API |
| `orbit-worker-tools` | `deploy/docker/worker-tools.Dockerfile` | Catalog tools the launcher copies into workers (`launcher.tools.image`) |

Tags are `X.Y.Z`, `X.Y`, `latest` and the full commit SHA; there is no `vX.Y.Z` image
tag (see [releasing.md](releasing.md)). Build locally with `scripts/build-images.sh`,
which builds all eight; the three harness images need the base worker image first.

```bash
docker build -f deploy/docker/api.Dockerfile -t orbit-api:dev .
docker build -f deploy/docker/worker.Dockerfile -t orbit-worker:dev .
docker build -f deploy/docker/web.Dockerfile -t orbit-web:dev .
docker build -f deploy/docker/launcher.Dockerfile -t orbit-launcher:dev .
```

## Compose

`deploy/compose/compose.yaml` is the full local stack: `db`, `nats`, `api`, `worker`,
`launcher` and `web`. `deploy/compose/compose.dev.yaml` starts only `db` and `nats`.
Compose is for local use; see [local.md](local.md) for the startup sequence. The full
stack needs `--env-file .env` and an `ORBIT_WORKER_TOKEN`.

## Helm

The default values pull the release images from GHCR and assume an nginx ingress:

- `imageRegistry` is `ghcr.io/opsifyhq/orbit`; set it to your own registry for a mirror
- images are built for `linux/amd64`
- default namespace `orbit`, ingress class `nginx`, ingress host `orbit.example.com`
  (override with `--set ingress.host=…`)

To install a release from GitHub, use the chart attached to it. The images default to the
chart's `appVersion`, so no tags need to be set:

```bash
helm upgrade --install orbit \
  https://github.com/opsifyhq/orbit/releases/download/vX.Y.Z/orbit-X.Y.Z.tgz \
  --namespace orbit --create-namespace \
  -f values-prod.yaml          # start from deploy/helm/orbit/values-prod.example.yaml
```

To install from a checkout with your own images:

```bash
helm upgrade --install orbit deploy/helm/orbit \
  --namespace orbit --create-namespace \
  -f deploy/helm/orbit/values-prod.example.yaml \
  --set imageRegistry=registry.example.com:5000 \
  --set api.tag=<version> --set worker.tag=<version> --set web.tag=<version> \
  --set launcher.tag=<version> --set launcher.tools.tag=<version> \
  --set opencodeWorker.tag=<version> --set piWorker.tag=<version>
```

The launcher is enabled by default and the API mints a worker token per launch, so no
worker token is needed. For a throwaway test cluster the default `values.yaml` also works
if you add `--set auth.acknowledgeInsecureDev=true`.

### `scripts/deploy.sh` is a development helper

`scripts/deploy.sh` wraps `helm upgrade --install` for a test cluster you name. It has no
default cluster, registry or host, and stops before contacting the cluster when a required
variable is missing. Use an existing namespace. The helper does not create one or
read nodes. The chart still needs the permissions of your selected profile.

Run the same command with `--dry-run` or `--dry-run=client` for a local
`helm template` check. This skips cluster lookups, including saved worker tokens,
and discards the rendered manifests because they may contain credentials. Supply
synthetic tokens when previewing fixed workers. Omit install-only flags such as
`--wait` for this check. For a server preview use Helm directly with
`--dry-run=server --hide-secret`. The helper rejects target flags such as
`--kube-context` and `-n` so token lookup and deployment always use the same target.

| Variable | Required | What it does |
|---|---|---|
| `KUBE_CONTEXT` | always | The cluster to deploy to |
| `NAMESPACE` | no | Existing namespace, default `orbit` |
| `VALUES` | no | A values file. Without one (or with the chart's `values.yaml`, which `make deploy` passes) the script adds the local overrides below |
| `REGISTRY`, `INGRESS_HOST` | without your own `VALUES` | With your own values file they are optional and replace its `imageRegistry` and ingress host |
| `TAG` | no | Defaults to the chart's `appVersion`. Applied to every workload, including `piWorker` and the launcher's tools image |
| `INGRESS_SCHEME` | no | `http` (default) or `https`: the scheme of the CORS origin and public base URL derived from `INGRESS_HOST`. Use `https` behind a TLS ingress |
| `SECRET_NAME` | no | The name of the release's Secret, when it does not follow the chart |

- **Local overrides** (only without your own values file):
  `platform.environment=development`, `auth.acknowledgeInsecureDev=true`,
  `postgresql.storageClassName=hostpath` and `nats.storageClassName=hostpath`. With any
  other values file these are left to that file, and the script never enables a fixed
  worker that the file disables. The two storage lines need a storage class named
  `hostpath`. On a cluster without one, name yours at the end of the command
  (`--set postgresql.storageClassName=… --set nats.storageClassName=…`); arguments you add
  come last and win.
- **Worker tokens:** fixed-worker tokens in the Secret that the same Helm release made are
  reused through an owner-only temporary values file, never on the command line. A Secret
  of your own (`secrets.existingSecret`) is left alone.

The companion scripts require the same `REGISTRY` and default `TAG` to `appVersion` too, so
set them for all three:

```bash
REGISTRY=registry.example.com:5000 TAG=<version> ./scripts/build-images.sh
PUSH_REGISTRY=registry.example.com:5000 REGISTRY=registry.example.com:5000 TAG=<version> \
  ./scripts/push-images.sh
KUBE_CONTEXT=your-cluster NAMESPACE=orbit REGISTRY=registry.example.com:5000 \
  TAG=<version> INGRESS_HOST=orbit.example.com ./scripts/deploy.sh
```

For production use the explicit Helm commands above.

The development defaults seed a mock worker profile (`platform.seedWorkerProfile=true`).
With the launcher enabled, start that profile from **Settings → Workers → Launch**.
If seeding is off, create a profile with an approved worker image first. If
`launcher.enabled=false`, use a fixed or external worker instead. Tokens are only needed for a fixed worker Deployment
(`worker.enabled=true` + `worker.token`) or a custom/external worker
(`POST /api/v1/worker-tokens`).

### Worker launcher (default worker path)

`launcher.enabled=true` is the default. The chart creates a namespaced
Role and RoleBinding for the launcher only (the rules are listed in
[kubernetes-launcher.md](kubernetes-launcher.md)); `orbit-api` never gets workload RBAC.
`launcher.token` is generated by the chart and reused from the release Secret across
upgrades; set it explicitly for GitOps, or disable the launcher and use fixed workers /
profile bootstrap manifests instead.

```bash
# explicit launcher token (for GitOps, put it in the values you keep outside Git)
helm upgrade orbit deploy/helm/orbit -n orbit --reuse-values \
  --set launcher.token="$LAUNCHER_TOKEN"
```

With `secrets.existingSecret`, store it there under the key `launcher-token` instead.

Launch images must be pullable by the cluster. Each launch sets `ORBIT_API_URL` and the
profile's worker token. Long-lived profiles run as a Deployment (Kubernetes recreates
them after node maintenance or eviction); single-execution launches run as a Job with a
TTL for cleanup. Harness auth is mounted from a Secret when configured, and the Secret's
name must match the `launcher.authSecrets` allowlist.

Ingress routes:

| Path | Goes to |
|---|---|
| `/a2a`, `/docs`, `/healthz`, `/readyz` | `orbit-api` |
| `/mcp` | the control-plane MCP server, when `mcp.enabled` and `mcp.ingress` are set |
| `/api` and `/` | `orbit-web` |

`orbit-web` passes `/api/*` on to the API. With OIDC or an API token it forwards the
caller's bearer token. With development sign-in it adds the development token itself, on
the server. The chart sets the nginx annotations that live updates need
(`proxy-buffering: off`, long timeouts). Point your host name at the ingress address in
DNS or in `/etc/hosts`.

The chart has been smoke-tested end-to-end on a single-node Kubernetes cluster
(ingress → web proxy → API → PostgreSQL → worker → mock harness → SSE).

### Helm values

The values you are most likely to set, all in `deploy/helm/orbit/values.yaml`. The full list
is under "Values reference" in `deploy/helm/orbit/README.md`.

| Value | Default | Meaning |
|---|---|---|
| `imageRegistry` | `ghcr.io/opsifyhq/orbit` | Prefix for every image, including the repository segment. Also passed to the API as `ORBIT_IMAGE_PREFIX` for worker profile defaults |
| `<component>.tag` | empty (`appVersion`) | Image tag per component: `api`, `web`, `worker`, `opencodeWorker`, `piWorker`, `launcher` |
| `imagePullSecrets` | `[]` | Pull secrets for the chart's own workloads. Pods that the launcher starts use the first one, unless `launcher.imagePullSecret` is set |
| `postgresql.enabled` | `true` | Bundled single-replica PostgreSQL for test clusters; use a managed database in production |
| `externalDatabase.*` | disabled | `enabled`, `url`, or `existingSecret` with `hostKey`, `portKey`, `databaseKey`, `userKey`, `passwordKey` (a CNPG application Secret works as is). `urlKey=uri` reads a ready-made URL. `sslMode` defaults to `require` |
| `nats.enabled` / `externalNats.*` | bundled NATS | JetStream is required. The API also starts without it and logs an error: check `checks.eventBus` in `/readyz` after you change the address or the credentials |
| `auth.mode` | `dev` | `dev` or `oidc` |
| `auth.acknowledgeInsecureDev` | `false` | Required to render dev auth with anonymous access behind the ingress |
| `auth.oidc.*` | empty | `issuer`, `audience`, `clientId`, `redirectUri`, `jwksUrl` (required in oidc mode), `scopes`, `autoProvision`, `defaultRole`, `roleClaim`, `emailClaim`, `groupRoles`, `teamGroups`, `autoCreateTeams`, `requireMappedGroup`, `syncRoles`, `requireVerifiedEmail`. See [oidc.md](oidc.md). OIDC can also be configured under Settings |
| `secrets.existingSecret` | empty | Operator-managed Secret. Required keys `database-url` and `master-key`; optional `launcher-token`, `oidc-client-secret` and, for fixed workers, `worker-token` / `opencode-worker-token` / `pi-worker-token` |
| `secrets.masterKey` | development key | Replace it; the chart refuses the development key when `platform.environment=production` |
| `worker.*`, `opencodeWorker.*`, `piWorker.*` | disabled | Optional fixed worker Deployments. Each needs a scoped worker token when enabled: `*.token` when the chart creates the Secret, or `worker-token` / `opencode-worker-token` / `pi-worker-token` in `secrets.existingSecret` |
| `launcher.enabled` | `true` | Worker launcher: starts worker Deployments and Jobs and receives a per-launch token from the API |
| `launcher.token` | generated | Shared bearer token between API and launcher, reused across upgrades |
| `launcher.authSecrets` | `orbit-opencode-auth*,orbit-pi-auth*` | Secret names (exact or `prefix*`) a worker profile may mount as `authSecretName`. Empty allows none. Sets `ORBIT_WORKER_AUTH_SECRETS` on the API and the launcher |
| `launcher.tools.allowed` | `utility` | Catalog tools worker profiles may add (`utility`, `infrastructure`, slugs, `all`, `none`). Sets `ORBIT_WORKER_TOOLS` on the API and the launcher; see [worker profiles](../guide/worker-profiles.md#extra-command-line-tools) |
| `launcher.tools.image`, `launcher.tools.tag` | `orbit-worker-tools`, chart version | Image the launcher copies tools from (`ORBIT_LAUNCHER_TOOLS_IMAGE`) |
| `launcher.imagePullSecret` | empty | Pull secret added to every pod the launcher creates. Empty: the first `imagePullSecrets` entry |
| `launcher.admissionPolicy.enabled` | `true` | ValidatingAdmissionPolicies that limit what the launcher ServiceAccount may create (names, Secret types, mounted Secrets, host access). Kubernetes 1.30+; cluster-scoped, so disable it when the installer has only namespace rights. When a platform team installs the policies itself, set `launcher.admissionPolicy.preinstalled=true` as well; the launcher then checks them before it starts. See [kubernetes-launcher.md](kubernetes-launcher.md#namespace-only-installation) |
| `networkPolicy.enabled` | `false` | Limits network traffic with NetworkPolicies. PostgreSQL, NATS and the launcher accept only the API. Worker pods accept nothing and reach only DNS, the API and the addresses that `networkPolicy.worker.*` allows. Needs a network plugin that enforces NetworkPolicy, and one of `monitoring.port`, `monitoring.token` or `monitoring.allowWorkersOnApiPort=true`, because workers can reach the API port. On in `values-prod.example.yaml` |
| `networkPolicy.worker.egressCidrs`, `.egressExcept`, `.extraEgress` | `0.0.0.0/0`, `::/0` minus private, CGNAT and link-local ranges; none | Worker egress. Every `egressExcept` range must lie inside each `egressCidrs` range of the same IP version, or Kubernetes refuses the policy: change both together. Add private Git hosts or model servers as `extraEgress` rules |
| `networkPolicy.api.extraEgress` | `[]` | API egress beyond DNS and the bundled database, NATS and launcher. Add an on-premises Exchange server used by the connection test, or another service the control plane must reach itself |
| `api.trustedProxies` | private ranges | Proxies whose `X-Forwarded-For` the rate limit believes; sets [`ORBIT_TRUSTED_PROXIES`](#api-orbit-api). Set it to your Pod CIDR when clients also connect from private ranges |
| `monitoring.port`, `.token`, `.annotations`, `.serviceMonitor`, `.allowWorkersOnApiPort` | `0`, none, `false`, off, `false` | How Prometheus reads `/metrics`. See [Observability](observability.md) |
| `mcp.enabled`, `.mode`, `.ingress`, `.allowedOrigins` | `false`, `read-only`, `false`, empty | Optional control-plane MCP server (`orbit-mcp http` from the `orbit-api` image); `ingress` routes `/mcp` to it. It forwards each client's own bearer token. See [control-plane-mcp.md](../guide/control-plane-mcp.md) |
| `api.autoMigrate` | `true` | Apply migrations on API start-up (`ORBIT_DB_AUTO_MIGRATE`); they take an advisory lock, so several replicas are safe |
| `api.podDisruptionBudget.enabled`, `.minAvailable` | `false`, `1` | PodDisruptionBudget for the API; on in `values-prod.example.yaml` |
| `nats.monitoring.enabled` | `false` | NATS HTTP monitoring on port 8222 (pod only, never on the Service) |
| `outbound.mode` | `open` | `allowlist`: only `outbound.allowedHosts` pass, in the API and every worker. Needs `networkPolicy.enabled=true` and a list that is not empty. See [Network and trust](disconnected-kubernetes.md#network-and-trust) |
| `outbound.allowPrivate` | `true` | Allow provider, output and work-source URLs that resolve to private ranges. Loopback and link-local addresses are blocked unless `outbound.allowedHosts` lists them. Cloud-metadata addresses are always blocked |
| `outbound.allowedHosts` | empty | Comma-separated hostnames, IPs or CIDRs exempt from the block (never metadata addresses) |
| `license.*` | empty | `existingSecret` and `key`, or an inline `value`. See [licensing.md](licensing.md) |
| `maxApprovalWaitSeconds` | `3600` | Most time a run may spend waiting for approvals; sets `ORBIT_MAX_APPROVAL_WAIT_SECONDS` on the launcher and workers |
| `approvalWaitSeconds` | `900` | How long one approval request stays open before it expires (up to a day; the total above still caps it); sets `ORBIT_APPROVAL_WAIT_SECONDS` on the launcher and workers |
| `platform.environment` | `development` | `production` makes the chart reject dev auth and default secrets |
| `platform.seedDemo` | `true` | Seed demo data |
| `platform.seedWorkerProfile` | `true` | Seed one launchable mock worker profile when a launcher is configured |
| `platform.corsOrigins`, `platform.publicBaseUrl` | `http://orbit.example.com` | Use `https://` in production |
| `platform.logFormat` | `json` | `json` or `text`, for the API, the launcher and the workers |
| `platform.bodyLimitBytes` | `2097152` | Maximum request body size. A worker's intake batch may be 16 MiB whatever this is |
| `platform.archiveAfterDays` | `30` | Archives older ended runs; `0` turns it off. See [What is archived and what is deleted](#what-is-archived-and-what-is-deleted) |
| `platform.outputDeliveryRetentionDays` | `30` | Deletes older finished notification deliveries; `0` keeps them |
| `platform.auditRetentionDays` | `0` | Deletes older audit entries; `0` keeps them |
| `platform.artifactRetentionDays` | `0` | Removes the content of older stored artifacts; `0` keeps it |
| `caCertificates.*` | disabled | Mount a private CA bundle into every workload and set `SSL_CERT_FILE`, `REQUESTS_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS` and `GIT_SSL_CAINFO` (git in the worker images does not read `SSL_CERT_FILE`) |
| `extraEnv`, `launcher.extraEnv` | `[]` | Extra environment variables (a list of env objects) for the API and the fixed workers, and for the launcher |
| `ingress.*` | enabled, `nginx`, host `orbit.example.com` | Annotations keep SSE buffering disabled. `ingress.tls.enabled` with `ingress.tls.secretName` turns on TLS |
| `vault.*` | disabled | Sets `VAULT_ADDR` only; no component reads it yet |

Apart from the launcher's admission policies, which are cluster-scoped, the chart creates
namespaced resources only; see
[namespace-only installation](kubernetes-launcher.md#namespace-only-installation).

### macOS "no route to host" while the cluster is up

If `curl https://KUBE_API_IP:16443/version` works but `kubectl` fails with
`dial tcp KUBE_API_IP:16443: connect: no route to host`, macOS Local Network privacy is
likely blocking the `kubectl` binary (unsigned/third-party binaries can be denied even
when the terminal app is allowed). Fix it in **System Settings → Privacy & Security →
Local Network** by enabling your terminal and `kubectl`, or run the deployment from an
allowed terminal. As a temporary workaround, forward the API through a loopback relay
started by an allowed interpreter (`127.0.0.1:16444` → `KUBE_API_IP:16443`) and use a
kubeconfig whose server is `https://127.0.0.1:16444`; kubectl then only needs loopback.

## Harness workers (OpenCode and Pi)

OpenCode and Pi run in separate execution-plane images
(`deploy/docker/worker-opencode.Dockerfile` and `deploy/docker/worker-pi.Dockerfile`) so
the control plane and base worker do not bundle harness frameworks. The fixed workers
below claim only their own executions (`ORBIT_WORKER_HARNESSES=opencode` or `pi`).
Claude Code has its own image (`deploy/docker/worker-claude.Dockerfile`, which sets
`ORBIT_WORKER_HARNESSES=claude_code`) but no fixed worker in the chart; start it from a
worker profile.

The default path needs no fixed worker and no token: create a worker profile with the
harness and its auth Secret (see [worker profiles](../guide/worker-profiles.md)), then
start it with **Launch** on its card under **Settings → Workers**. The launcher mints a scoped token per launch. Use a
fixed Deployment only when you want a long-running worker outside that path.

### Fixed OpenCode worker

```bash
# 1. export credentials from a logged-in OpenCode install (contains secrets)
opencode auth export > /tmp/auth-export.json
kubectl -n orbit create secret generic orbit-opencode-auth \
  --from-file=auth-export.json=/tmp/auth-export.json

# 2. issue a token scoped to the harness; ORBIT_ADMIN_TOKEN is an API token of an Owner
TOKEN=$(curl -sf -X POST https://orbit.example.com/api/v1/worker-tokens \
  -H "Authorization: Bearer $ORBIT_ADMIN_TOKEN" -H 'content-type: application/json' \
  -d '{"name":"fixed-opencode","harnesses":["opencode"]}' | jq -r .token)

# 3. enable the worker (the chart writes the token into its own Secret)
helm upgrade orbit deploy/helm/orbit -n orbit --reuse-values \
  --set opencodeWorker.enabled=true \
  --set opencodeWorker.token="$TOKEN" \
  --set opencodeWorker.auth.existingSecret=orbit-opencode-auth
```

Only an Owner can issue this token, because it can claim the runs of every team. The web
app has no page for it: there you get a token only with the command that starts a worker by
hand from a worker setup.

With `secrets.existingSecret` (production), the chart does not create a Secret, so store
the token there instead of passing `--set opencodeWorker.token`:

```bash
kubectl -n orbit patch secret orbit-secrets --type=merge \
  -p "{\"stringData\":{\"opencode-worker-token\":\"$TOKEN\"}}"
helm upgrade orbit deploy/helm/orbit -n orbit --reuse-values \
  --set opencodeWorker.enabled=true \
  --set opencodeWorker.auth.existingSecret=orbit-opencode-auth
```

An init container imports the credentials into a writable emptyDir; the main container
runs as non-root and executes `opencode run --standalone --format json`. Tested with
OpenCode v2.3.0. Rotate credentials by recreating the Secret and restarting the
Deployment. For local Docker/OrbStack, mount the exported auth file similarly or run the
worker with `ORBIT_WORKER_HARNESSES=opencode` and a writable `HOME`.

### Fixed Pi worker

```bash
# 1. copy the Pi agent directory from a logged-in machine (contains secrets)
kubectl -n orbit create secret generic orbit-pi-auth \
  --from-file=auth.json=$HOME/.pi/agent/auth.json

# 2. issue a Pi-only token, then enable the worker
TOKEN=$(curl -sf -X POST https://orbit.example.com/api/v1/worker-tokens \
  -H "Authorization: Bearer $ORBIT_ADMIN_TOKEN" -H 'content-type: application/json' \
  -d '{"name":"fixed-pi","harnesses":["pi"]}' | jq -r .token)
helm upgrade orbit deploy/helm/orbit -n orbit --reuse-values \
  --set piWorker.enabled=true \
  --set piWorker.token="$TOKEN" \
  --set piWorker.auth.existingSecret=orbit-pi-auth
```

With `secrets.existingSecret`, add the `pi-worker-token` key to that Secret and omit
`--set piWorker.token`, as for OpenCode above. Tested with Pi v1.5.2.

## Bundled vs external dependencies

`values.yaml` bundles PostgreSQL and NATS for test clusters (single replica, PVC-backed).
Production uses `values-prod.example.yaml`: external PostgreSQL/NATS, OIDC, TLS and an
externally managed Secret with `database-url` and `master-key`. The bundled PostgreSQL
runs as a non-root user (UID, GID and `fsGroup` 999 unless `postgresql.runAsUser`,
`runAsGroup` or `fsGroup` say otherwise) with every capability dropped and no privilege
escalation, so its data directory must be writable by that user or group; it is not a
production-grade database deployment.

For a cluster with no route to the internet, see
[Disconnected Kubernetes profile](disconnected-kubernetes.md): the inventory of everything
such an install depends on, and `values-offline.example.yaml`. That profile is defined
but has not been run on a disconnected cluster.

### What is archived and what is deleted

`platform.archiveAfterDays` (default `30`, `0` disables) archives ended runs, team runs and
worker launches older than that. Archived runs are never deleted; the lists hide them until
you choose another filter. **Executions** offers Current, Archived, and Current and
archived. **Team runs** offers Not archived, Archived and All.

`platform.outputDeliveryRetentionDays` (`ORBIT_OUTPUT_DELIVERY_RETENTION_DAYS`, default
`30`, `0` keeps them) deletes finished notification deliveries older than that.

`platform.auditRetentionDays` (`ORBIT_AUDIT_RETENTION_DAYS`, default `0`, which keeps
audit logs forever) deletes audit log entries older than that window once a day. Unlike
archiving, this permanently removes rows; set `0` if compliance requires indefinite retention.

`platform.artifactRetentionDays` (`ORBIT_ARTIFACT_RETENTION_DAYS`, default `0`, which keeps
it) permanently removes the content of stored artifacts older than that window once a day.
The artifact's record, its origin and its digest stay. Harness event logs can still hold up
to 8 KiB of the content.

### Image tags, service accounts and Vault

Image tags default to the `appVersion` of the chart: chart X.Y.Z pulls `orbit-*:X.Y.Z`, the
tags CI publishes for that release. Override per component with
`--set api.tag=…`, `worker.tag`, `web.tag`, `launcher.tag`, `launcher.tools.tag`,
`opencodeWorker.tag` or `piWorker.tag`.

The chart creates a ServiceAccount with token automounting disabled for the API, web and
workers, and a separate ServiceAccount with a Role for the launcher. These are namespaced.
With `launcher.admissionPolicy.enabled=true` (the default) it also creates
ValidatingAdmissionPolicies and their bindings, which are cluster-scoped, so the installer
needs cluster rights for them. Without cluster rights, apply
`deploy/helm/orbit/values-namespace.yaml` last and use fixed workers (see
[kubernetes-launcher.md](kubernetes-launcher.md#namespace-only-installation)).
`vault.*` only sets `VAULT_ADDR`; ORBIT does not read Vault.

## Kubernetes workloads per launch

The launcher (`launcher.enabled=true`) creates workloads in the release namespace:

- **Long-lived worker profiles** start as a `Deployment` with the profile's number of
  replicas (1 by default), so Kubernetes recreates a pod after eviction or node
  maintenance.
- **Single-execution launches** start as a `Job` with `restartPolicy: Never`,
  `backoffLimit: 0` and `ttlSecondsAfterFinished: 300`, so the pod is isolated per
  execution and cleaned up automatically.

Each launch also gets a Secret (`<workload>-env`) that holds the worker token and the
profile's environment values; it is owned by the workload and deleted with it. The
launcher's Role (pods, pods/log, deployments, jobs and write-only access to secrets) is
listed in [kubernetes-launcher.md](kubernetes-launcher.md). The control plane never
receives cluster credentials.

The base worker can also run the harness in a local Docker container per execution
(`ORBIT_EXECUTION_DRIVER=docker`, with `ORBIT_EXECUTION_IMAGE`).

## Building a custom worker image

A worker image only needs the `orbit-worker` binary, which also contains the tool broker
(`orbit-worker mcp-broker`), and a harness CLI.

### Minimal Dockerfile

```dockerfile
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 orbit \
    && useradd --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin orbit

# Copy the single worker binary (download from GitHub releases or build from source).
COPY orbit-worker /usr/local/bin/orbit-worker
RUN chmod 0755 /usr/local/bin/orbit-worker

# Add your harness CLI here, e.g.:
# RUN npm install -g @earendil-works/pi-coding-agent@1.5.2
# or: RUN curl -fsSL ... -o /usr/local/bin/opencode && chmod 0755 /usr/local/bin/opencode

USER 10001:10001
ENV ORBIT_WORKSPACE_ROOT=/tmp/orbit-workspaces
ENTRYPOINT ["/usr/local/bin/orbit-worker"]
```

### Required environment variables

| Variable | Required | Description |
|---|---|---|
| `ORBIT_API_URL` | yes | Control plane URL (e.g. `http://orbit-api:8080`) |
| `ORBIT_WORKER_TOKEN` | yes | Worker auth token. Platform workers get one per launch; custom workers use `POST /api/v1/worker-tokens` or a profile bootstrap manifest. |
| `ORBIT_WORKER_HARNESSES` | no | Comma-separated harness kinds this worker claims (`mock`, `opencode`, `pi`, `claude_code`). Default: `mock,opencode,pi`; the Claude Code image sets `claude_code`. Set it explicitly |
| `ORBIT_WORKER_TARGET` | no | `local` (default), `docker`, or `kubernetes` (must match agent placement) |
| `ORBIT_WORKSPACE_ROOT` | no | Writable scratch dir (default `/tmp/orbit-workspaces`) |
| `ORBIT_WORKER_POLL_MS` | no | Poll interval in ms (default `1000`) |
| `ORBIT_WORKER_CONCURRENCY` | no | Max concurrent executions (default `4`) |
| `ORBIT_MAX_APPROVAL_WAIT_SECONDS` | no | Most time (seconds), in total, a run may spend paused waiting for approvals (default `3600`). Past it, further actions that need approval are refused, and waiting counts toward the run's own timeout. Set the same value on the launcher: Job `activeDeadlineSeconds` and the Docker dispatch backstop are `timeout + this budget + grace`. |
| `ORBIT_APPROVAL_WAIT_SECONDS` | no | How long (seconds) one approval request stays open before it expires (default `900`, at most 86400). `ORBIT_MAX_APPROVAL_WAIT_SECONDS` still caps the total per run, so raise both for a longer wait. Set the same value on the launcher. |
| `ORBIT_WORKER_PROFILE_ID` | no | Set by the launcher and the profile bootstrap snippets. The worker does not load a profile from it: the API applies the profile its token belongs to |

### Obtaining the binary

Pre-built binaries are attached to every GitHub release:

- `orbit-worker-linux-amd64` (x86_64 Linux). No other platform is built.

Or build from source:

```bash
cargo build --release -p orbit-worker --bin orbit-worker
# binary: target/release/orbit-worker
```

### Verifying connectivity

After starting the worker, check `GET /api/v1/workers` — the worker should appear
with `live: true` within 30 seconds. Executions with matching harness and placement
will be claimed automatically.

## Production checklist

The default Compose file and `values.yaml` are for local and test use. Before exposing
ORBIT on a reachable host or cluster, override at least:

| Area | Required override |
|---|---|
| Auth | `auth.mode=oidc` with issuer, audience and `jwksUrl` (see `values-prod.example.yaml`); never `dev` auth or `allowAnonymous`. The chart fails to render dev auth with anonymous access behind the ingress unless `auth.acknowledgeInsecureDev=true` (throwaway clusters only) |
| Environment | `platform.environment=production`. The chart then rejects `auth.mode=dev`, the published development master key and the default bundled Postgres password. The API itself refuses `ORBIT_AUTH_MODE=dev`, the development master key and the in-memory event bus when `ORBIT_ENV=production` |
| Database | `externalDatabase.enabled=true` (preferred), or a non-default `postgresql.password` for the bundled instance |
| Master key | Your own `secrets.masterKey` or `master-key` in `secrets.existingSecret` (`openssl rand -base64 32`; see ADR 0004) |
| Launcher | A random `launcher.token` or `launcher-token` key in the existing Secret (`openssl rand -base64 36`). In Compose set `ORBIT_LAUNCHER_TOKEN`; the launcher port is not published |
| Launcher exposure | `networkPolicy.enabled=true` on a CNI that enforces it, so only the API pods reach the launcher (8090), the database and NATS, and workers reach only DNS, the API and public addresses. Keep `launcher.admissionPolicy.enabled=true` (Kubernetes 1.30+) so a leaked launcher token cannot mount platform Secrets |
| Worker secrets | Keep `launcher.authSecrets` as narrow as your auth Secret names allow. Profiles may mount only matching Secrets |
| Outbound URLs | `outbound.allowPrivate=false` unless you run private model servers, and list the exceptions in `outbound.allowedHosts` |
| Ingress | `ingress.tls.enabled=true` with a valid certificate Secret; `https://` in `platform.corsOrigins` and `platform.publicBaseUrl` |
| Seed data | `platform.seedDemo=false` |
| Retention | Decide `platform.archiveAfterDays` and `platform.auditRetentionDays` |

Use Compose only for local development. Both stacks bind published ports to
`127.0.0.1`. The full stack publishes Postgres (5432), NATS (4222), API (8080)
and web (3000). Workers reach the API over the Compose workers network. The
launcher stays private. Only the infrastructure-only stack publishes the NATS
monitor (8222). Keep dev authentication private, including on shared hosts.
See [local development](local.md) for remote access.

## Environment variables

The Helm chart sets these for you; set them directly for Compose or a native run. The
Compose files and `.env.example` in the repository root show working development values.
Defaults are those in the code. Variables of the form `ORBIT_OIDC_*` are explained in
[oidc.md](oidc.md).

### API (`orbit-api`)

| Variable | Default | Meaning |
|---|---|---|
| `ORBIT_ENV` | `development` | `production` enables the refusals listed in the checklist and JSON logs |
| `ORBIT_HTTP_ADDR` | `0.0.0.0:8080` | Listen address |
| `ORBIT_DATABASE_URL` | local development URL | PostgreSQL connection URL. Alternatively `ORBIT_DATABASE_HOST`, `_PORT`, `_NAME`, `_USER`, `_PASSWORD` and `_SSLMODE` (default `require`) |
| `ORBIT_DB_MAX_CONNECTIONS` | `10` | Pool size |
| `ORBIT_DB_AUTO_MIGRATE` | `true` | Apply migrations at startup. Like the two `ORBIT_SEED_*` settings: `true`/`false` in any case, `1`/`0`, `yes`/`no` or `on`/`off`; any other value, also an empty one, stops the start |
| `ORBIT_MASTER_KEY` | development key | Base64 32-byte key that encrypts stored credentials. Required in production |
| `ORBIT_EVENTS_DRIVER` | `memory` | `nats` or `memory`. `memory` is refused in production |
| `ORBIT_NATS_URL` | `nats://localhost:4222` | NATS server |
| `ORBIT_NATS_STREAM` | `ORBIT` | JetStream stream name |
| `ORBIT_NATS_STREAM_MAX_BYTES` | 1 GiB | Stream size cap in bytes; `-1` removes the cap |
| `ORBIT_EVENTS_MEMORY_CAPACITY` | `4096` | Buffer size of the in-memory event bus |
| `ORBIT_CORS_ORIGINS` | `http://localhost:3000` | Comma-separated allowed origins |
| `ORBIT_PUBLIC_BASE_URL` | `http://localhost:8080` | Externally visible URL |
| `ORBIT_BODY_LIMIT_BYTES` | `2097152` | Maximum request body. A worker's intake batch may be 16 MiB whatever this is |
| `ORBIT_ANON_RATE_LIMIT_PER_MINUTE` | `120` | Per-client budget per 60-second window on public/unauthenticated routes (health, metrics, meta, OIDC helpers, OpenAPI/Swagger). Excess requests get `429 rate_limited` with `Retry-After`; authenticated and worker routes are unaffected |
| `ORBIT_TRUSTED_PROXIES` | empty (chart: private ranges; Compose: `172.16.0.0/12`) | Addresses or CIDRs of your own proxies, separated by commas. The rate limit takes the client address from `X-Forwarded-For` only for requests from these proxies: the right-most address that is not a trusted proxy. Without it, everyone behind the web proxy shares one budget. List only proxies that append the real client address |
| `ORBIT_METRICS_ADDR` | _(unset)_ | Dedicated listener for `/metrics` and `/healthz`, e.g. `0.0.0.0:9090`. When set, the API port stops serving `/metrics`. See [Observability](observability.md) |
| `ORBIT_METRICS_TOKEN` | _(unset)_ | Bearer token a Prometheus scraper must send to read `/metrics`. Unset leaves the endpoint open; set but empty stops the API at startup |
| `ORBIT_SEED_DEMO` | `true` | Seed demo data |
| `ORBIT_SEED_WORKER_PROFILE` | `true` | Seed a launchable mock worker profile |
| `ORBIT_DEFAULT_ORG_SLUG`, `ORBIT_DEFAULT_ORG_NAME` | `orbit`, `ORBIT` | Default organization |
| `ORBIT_WORKER_API_URL` | `http://orbit-api:8080` | API URL that launched workers use |
| `ORBIT_LAUNCHER_URL`, `ORBIT_LAUNCHER_TOKEN` | unset | Launcher address and shared bearer token. Without a URL, launching is unavailable |
| `ORBIT_LAUNCHER_TARGET` | unset | Where that launcher starts workers: `docker` or `kubernetes`. **Add a worker** and the seeded worker setup start from it. Compose and the chart set it |
| `ORBIT_IMAGE_PREFIX`, `ORBIT_IMAGE_TAG` | `ghcr.io/opsifyhq/orbit`, the API's own version | Default image for worker profiles that name none. The chart and Compose always set it |
| `ORBIT_CA_SECRET_NAME`, `ORBIT_CA_SECRET_KEY` | unset, `ca-bundle.crt` | Custom CA Secret mounted into launched workers |
| `ORBIT_WORKER_AUTH_SECRETS` | `orbit-opencode-auth*,orbit-pi-auth*` | Allowlist for a profile's `authSecretName` (also read by the launcher) |
| `ORBIT_WORKER_TOOLS` | `utility` | Catalog tools a profile may add (also read by the launcher) |
| `ORBIT_ARCHIVE_AFTER_DAYS` | `30` | Archive terminal runs older than this; `0` disables |
| `ORBIT_OUTPUT_DELIVERY_RETENTION_DAYS` | `30` | Delete terminal output deliveries older than this; `0` keeps them |
| `ORBIT_AUDIT_RETENTION_DAYS` | `0` | Delete audit entries older than this; `0` keeps them |
| `ORBIT_ARTIFACT_RETENTION_DAYS` | `0` | Remove the content of stored artifacts older than this; `0` keeps it |
| `ORBIT_EXECUTION_TIMEOUT_GRACE_SECONDS` | `300` | Slack added to a run's timeout before the platform ends a run that is still `running` |
| `ORBIT_WORKER_STALE_RETENTION_HOURS` | `24` | Hours a worker heartbeat row is kept after the worker disappears (minimum 1) |
| `ORBIT_MAX_APPROVAL_WAIT_SECONDS` | `3600` | Most time a run may wait for approvals |
| `ORBIT_APPROVAL_WAIT_SECONDS` | `900` | How long one approval request stays open |
| `ORBIT_OUTBOUND_ALLOW_PRIVATE` | `true` | Allow private address ranges in provider, connection, output and work-source URLs. A value that is not a boolean blocks them. Set this and the next two on the API, the workers and the launcher, which hands them to the workers it starts; Helm does so from `outbound.*` |
| `ORBIT_OUTBOUND_ALLOWED_HOSTS` | empty | Hostnames, IPs or CIDRs exempt from the outbound block |
| `ORBIT_OUTBOUND_MODE` | `open` | `allowlist`: only `ORBIT_OUTBOUND_ALLOWED_HOSTS` pass, and connections and providers that would use another host are refused when saved |
| `ORBIT_LICENSE`, `ORBIT_LICENSE_FILE` | unset | Licence token inline or as a file (`/etc/orbit/license.jwt` is also checked). See [licensing.md](licensing.md) |
| `ORBIT_LOG_FORMAT` | `text` (`json` in production) | Log format |
| `RUST_LOG` | `info` | Log filter. At `info`, every 4xx (`info`) and 5xx (`warn`) request leaves one `request finished` line with status, route, latency and `request.id`; successful requests are logged at `debug` |
| `ORBIT_ALLOW_API_TOKENS` | `true` | Set `false` to reject API tokens (`orbit_sk_…`) |
| `ORBIT_AUTH_MODE` | `dev` | `dev` or `oidc`. `dev` is refused in production |
| `ORBIT_DEV_AUTH_ALLOW_ANONYMOUS` | `true` | Development sign-in: a request without a token is the development user |
| `ORBIT_DEV_TOKEN` | `orbit-dev-token` | Development sign-in: the bearer token of that user |
| `ORBIT_DEV_USER_EMAIL`, `ORBIT_DEV_USER_NAME`, `ORBIT_DEV_USER_ROLE` | `dev@orbit.local`, `ORBIT Developer`, `owner` | Development sign-in: who that user is |
| `ORBIT_WORKER_TOKEN_TTL_DAYS` | `90` | Days until a new worker token expires (1 to 3650). See [worker tokens](../guide/worker-profiles.md#tokens) |

### Worker (`orbit-worker`)

| Variable | Default | Meaning |
|---|---|---|
| `ORBIT_API_URL` | `http://localhost:8080` | Control plane URL |
| `ORBIT_WORKER_TOKEN` | required | Scoped worker token |
| `ORBIT_WORKER_HARNESSES`, `ORBIT_WORKER_TARGET`, `ORBIT_WORKER_PROFILE_ID` | see "Required environment variables" above | Claimed harnesses, placement, profile |
| `ORBIT_WORKER_POLL_MS` | `1000` | Poll interval (the chart and Compose set 500) |
| `ORBIT_WORKER_CONCURRENCY` | `4` | Concurrent executions |
| `ORBIT_WORKER_HEARTBEAT_SECONDS` | `10` | Heartbeat interval (minimum 2) |
| `ORBIT_WORKER_DRAIN_SECONDS` | `8` | How long a stopping worker lets its runs finish before it interrupts them (`0` interrupts at once). A run that takes longer fails with `worker_shutdown`, for example at an upgrade; see [Terminating polling workers](kubernetes-launcher.md#terminating-polling-workers) |
| `ORBIT_WORKER_SHUTDOWN_GRACE_SECONDS` | `15` | Time to report running work after SIGTERM |
| `ORBIT_CURL_BIN` | `curl` | On the worker: the curl program the Exchange connector calls |
| `ORBIT_WORKSPACE_ROOT` | `/tmp/orbit-workspaces` | Scratch directory. A worker that is alone in it removes the workspaces an earlier worker left when it was killed |
| `ORBIT_EXECUTION_DRIVER` | `process` | `process` or `docker` (a container per execution) |
| `ORBIT_WORKER_INSTANCES` | `false` | `true` keeps one long-running harness instance per continuous runtime (`process` driver, long-lived workers; the mock harness and OpenCode). Several workers may enable it: a lease in the control plane lets one of them hold a runtime's instance at a time. See [the runtime contract](../architecture/runtime-contract.md#the-instance-lease) |
| `ORBIT_INSTANCE_IDLE_SECONDS`, `ORBIT_INSTANCE_MAX_LIFETIME_SECONDS`, `ORBIT_INSTANCE_MAX` | `900`, `86400`, `4` | Stop an idle instance (minimum 10), replace an old one at its next turn (minimum 60), and the most instances per worker; further runtimes run on demand |
| `ORBIT_EXECUTION_IMAGE`, `ORBIT_EXECUTION_IMAGE_<HARNESS>` | unset | Image for the docker driver; the per-harness form (for example `ORBIT_EXECUTION_IMAGE_OPENCODE`) wins |
| `ORBIT_DOCKER_BIN` | `docker` | Docker CLI used by the docker driver |
| `ORBIT_DISPATCH_REWRITE_HOSTS` | on | Set `false` to stop rewriting `localhost` to `host.docker.internal` for dispatched containers |
| `ORBIT_DISPATCH_CPUS`, `ORBIT_DISPATCH_MEMORY` | `2`, `2g` | `--cpus` and `--memory` for dispatched containers (Docker syntax); `0` disables a limit, invalid values (and a CPU value below `0.01`, which Docker refuses) keep the default |
| `ORBIT_DOCKER_USER`, `ORBIT_DOCKER_PIDS_LIMIT`, `ORBIT_DOCKER_HOST_GATEWAY` | `10001:10001`, `4096`, `auto` | Sandbox for dispatched containers, as for launcher Docker launches; capabilities are always dropped and `no-new-privileges` always set (see [kubernetes-launcher.md](kubernetes-launcher.md)) |
| `ORBIT_MCP_BROKER_BIN` | `/usr/local/bin/orbit-worker` | Tool broker command; see [local.md](local.md) |
| `ORBIT_MAX_APPROVAL_WAIT_SECONDS` | `3600` | Same budget as above |
| `ORBIT_APPROVAL_WAIT_SECONDS` | `900` | How long one approval request stays open |

### Launcher (`orbit-launcher`)

| Variable | Default | Meaning |
|---|---|---|
| `ORBIT_LAUNCHER_TOKEN` | required | Bearer token the API presents |
| `ORBIT_LAUNCHER_ADDR` | `0.0.0.0:8090` | Listen address |
| `ORBIT_LAUNCHER_NAMESPACE` | `orbit` | Namespace for workloads |
| `ORBIT_LAUNCHER_KUBECTL`, `ORBIT_LAUNCHER_DOCKER` | `kubectl`, `docker` | CLI binaries |
| `ORBIT_LAUNCHER_DOCKER_RETENTION` | `1h` | How long the container of a finished single run is kept for inspection, such as `90m` or `1h30m` |
| The remaining launcher variables | | Listed in [kubernetes-launcher.md](kubernetes-launcher.md) and [local.md](local.md) |

### Web (`orbit-web`)

| Variable | Default | Meaning |
|---|---|---|
| `ORBIT_API_INTERNAL_URL` | `http://localhost:8080` | Server-side proxy target for `/api/*` |
| `ORBIT_WEB_DEV_TOKEN` | unset | Bearer token the proxy injects in dev auth mode |
| `NEXT_PUBLIC_ORBIT_API_URL` | empty | Browser-reachable API URL for split-domain setups; empty uses the same-origin proxy. Compiled into the bundle at build time |
| `NEXT_PUBLIC_ORBIT_DEV_TOKEN` | unset | Development token compiled into the bundle; do not use outside local development |

Some variables are set by the platform and are not for operators: the worker environment
(`ORBIT_WORKER_ID`, `ORBIT_SINGLE_EXECUTION_ID`, `ORBIT_BROKER_URL`, `ORBIT_BROKER_TOKEN`),
the git credential variables (`ORBIT_GIT_TOKEN`, `ORBIT_GIT_USERNAME`) and the harness
provider variables (`ORBIT_PROVIDER_API_KEY_*`, `ORBIT_PROVIDER_HEADER_*`). Variables for
tests are listed in [testing.md](testing.md).
