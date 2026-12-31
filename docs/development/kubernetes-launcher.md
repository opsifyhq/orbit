# Kubernetes worker launch authentication

## Overview

The `orbit-launcher` service is the only component with cluster privileges. It shells
out to `kubectl` to create and manage worker pods. The API never receives kubectl
or Docker socket access — it stores launch intent and calls the launcher over a
separate authenticated HTTP channel.

The launcher is the default way platform workers run (`launcher.enabled=true` in the Helm
chart). The API mints a scoped worker token per launch, hands it to the launcher, and
revokes it when the launch stops. Operators do not issue worker tokens for platform
workers; tokens exist for custom/external workers only.

Each launcher process runs at most two `kubectl` children at once. Launch,
status, stop and log requests share this limit. A burst can increase queue
time, so check both launch latency and launcher memory under the expected
load. Running worker Jobs do not occupy these slots.

## How authentication works

### 1. In-cluster service account (Helm chart, recommended)

When the launcher runs inside the cluster, `kubectl` uses the pod's mounted service
account token (`/var/run/secrets/kubernetes.io/serviceaccount/token`). The Helm chart
works this way: it creates a launcher ServiceAccount and the Role below, and mounts no
kubeconfig. No further setup is needed.

### 2. Kubeconfig (launcher outside the cluster)

When you run the launcher yourself outside the cluster, point `kubectl` at a kubeconfig:
mount it at `~/.kube/config` (for example `/home/orbit/.kube` in the launcher image) or
set `KUBECONFIG`. The chart does not do this.

## RBAC requirements

The launcher needs these permissions in the target namespace:

```yaml
rules:
- apiGroups: [""]
  resources: ["pods"]
  verbs: ["get", "list", "watch", "create", "delete"]
- apiGroups: [""]
  resources: ["pods/log"]
  verbs: ["get"]
- apiGroups: ["apps"]
  resources: ["deployments"]
  verbs: ["get", "list", "watch", "create", "delete"]
- apiGroups: ["batch"]
  resources: ["jobs"]
  verbs: ["get", "list", "watch", "create", "delete"]
- apiGroups: [""]
  resources: ["secrets"]
  verbs: ["create", "delete"]   # per-launch env Secret; no read access
```

The Helm chart creates a dedicated `ServiceAccount` and `Role`/`RoleBinding` for this.

Some namespaces grant no `list` and no access to pods or Jobs. Long-running workers still
launch there with `get`, `create` and `delete` on Deployments and `create` on Secrets.
Status then comes from the Deployment itself (see
[Without permission to list](#without-permission-to-list)). Worker logs and
single-execution Jobs stay unavailable. This path is covered by tests with a stand-in
`kubectl`, not yet by a run against a restricted cluster.

RBAC cannot limit `create` by name or content, so this Role alone would let anyone with
the launcher's token create a pod that mounts any Secret in the namespace (the master
key, the database URL), or delete ORBIT's own workloads. The chart therefore also
installs three ValidatingAdmissionPolicies that apply only to requests from the
launcher ServiceAccount (`launcher.admissionPolicy.enabled`, default `true`, rendered on
Kubernetes 1.30 and later):

| Policy | Allows only |
|---|---|
| `<ns>-<release>-launcher-secrets` | Secrets named `orbit-worker-<launch>-env`, of type `Opaque` |
| `<ns>-<release>-launcher-names` | Pods, Deployments and Jobs named `orbit-worker-<launch>` (create and delete) |
| `<ns>-<release>-launcher-workloads` | Pod specs whose `secretKeyRef`s name the workload's own `-env` Secret, whose only volumes are `emptyDir` and harness auth Secrets allowed by `launcher.authSecrets` or the CA bundle (never a platform Secret), with no `envFrom` Secrets, host namespaces, privileged containers or privilege escalation, the default ServiceAccount without a mounted token, and the labels `app.kubernetes.io/name: orbit-worker` and `orbit.launch-id` without an `app.kubernetes.io/instance` or `component`, so that no Service or NetworkPolicy takes the pod for another ORBIT component |

The policies do not know other applications. A Service of another application in the same
namespace that selects pods by labels of its own could still be matched, which is one more
reason to give ORBIT a namespace of its own. The volume and label rules are checked by the
chart's render tests, not yet by a run against a real API server.

### Installation ownership and permissions

Use one dedicated namespace per trust boundary. Anyone who can create arbitrary
pods there can typically access the namespace's Secrets. The launcher policy
only matches the named launcher's identity, not the installer or other workloads.

| Identity | Create and change | Inspect | Remove |
|---|---|---|---|
| Cluster administrator | Provision namespace, installer binding, admission policies and bindings | Discover admissionregistration.k8s.io/v1, inspect policy status and test enforcement with authorized impersonation | Remove administrator-owned bindings and policies only after the launcher is gone |
| Namespace installer | Create, patch and update Helm release Secrets, accounts, Roles and bindings, Services, Deployments, PVCs and enabled optional resources in the namespace | Get, list and watch those resources and pods for rollout | Delete release resources, including bundled PVCs. Check backups first |
| Combined installer | Both scopes above when Helm owns admission | Both scopes | Helm also deletes release policies |
| API, web and fixed workers | No Kubernetes writes required | No Kubernetes reads required | None |
| Launcher | Create worker pods, Jobs, Deployments and per-launch Secrets, no update or patch | Get, list and watch workloads, get pod logs, no read of Secrets | Delete only permitted worker resources |
| Generated Jobs | No Kubernetes permissions by default | No mounted service account token | None |

The namespace installer must be allowed to delegate the launcher's exact Role
permissions. A namespaced binding to the built-in admin role is sufficient for
the test. Narrow it to installed resource kinds and verbs for the site. Optional
cross-namespace ServiceMonitor resources require separate authorization.

### Namespace-only installation

Use the namespace overlay `deploy/helm/orbit/values-namespace.yaml` last on
every install and upgrade. This path requires no Role or RoleBinding creation,
cluster policy access or impersonation by the installer. Provide only the
namespaced permissions needed for the enabled chart resources. Use fixed
workers. Checking PVC deletion does not establish backing volume disposal.

Dynamic Jobs are a separate option when the platform already enforces equivalent
controls. Disabling chart-managed policies alone proves nothing about enforcement.
An independent platform owner can render only `templates/launcher-admission.yaml`
using the exact release, namespace, chart, policy inputs and Kubernetes version.
The owner manages those six resources separately and must verify the namespace
selector, launcher identity and Deny action. Never give these rights to the
namespace installer. The chart supports this with
`launcher.admissionPolicy.preinstalled=true`: the launcher checks the policies with server
dry runs before it starts. Follow
"Dynamic Jobs with platform-managed launcher safeguards" in `deploy/helm/orbit/README.md`.

For the optional platform-managed path, check a compliant Job and require
specific admission denials for an outside image, unexpected Secret and privileged
container with authorized server-side dry runs under the actual launcher
identity. A generic RBAC refusal does not establish policy enforcement. Recheck
on every change. Stop launches if proof is unavailable. Preserve ownership on
upgrade and uninstall. Long policy names
include a hash of namespace and release name. Coordinate replacements with
the platform owner before resuming launches.

## Image pull secrets

If your registry requires authentication:

With Helm set `launcher.imagePullSecret=registry-credentials`. Without it the launcher uses
the first `imagePullSecrets` entry. Elsewhere set the variable on the launcher:

```bash
ORBIT_LAUNCHER_IMAGE_PULL_SECRET=registry-credentials
```

The launcher adds `imagePullSecrets` to every pod it creates.

## Key environment variables

| Variable | Default | Purpose |
|---|---|---|
| `ORBIT_LAUNCHER_TOKEN` | required | Bearer token the API uses to authenticate to the launcher. The Helm chart generates it and reuses it from the release Secret when `launcher.token` is empty; set the value explicitly for GitOps. |
| `ORBIT_LAUNCHER_ADDR` | `0.0.0.0:8090` | Listen address. |
| `ORBIT_LAUNCHER_NAMESPACE` | `orbit` | Target namespace for worker workloads. |
| `ORBIT_LAUNCHER_KUBECTL` | `kubectl` | Path to kubectl. |
| `ORBIT_LAUNCHER_DOCKER` | `docker` | Path to the Docker CLI (Docker launches). |
| `ORBIT_LAUNCHER_IMAGE_PULL_SECRET` | unset | Secret name for registry auth. |
| `ORBIT_LAUNCHER_IMAGE_ALIASES` | unset | Rewrite registry hosts, as comma-separated `from=to` pairs (for example `192.0.2.10:5000=registry.example.test:5000`). |
| `ORBIT_LAUNCHER_JOB_DEADLINE_SECONDS` | `7200` | Job deadline when the API sends no timeout. |
| `ORBIT_LAUNCHER_DOCKER_RETENTION` | `1h` | How long single-execution Docker containers are kept after they ended, in hours, minutes and seconds (`90m`, `1h30m`). |
| `ORBIT_MAX_APPROVAL_WAIT_SECONDS` | `3600` | Approval budget added to the Job deadline; set it identically on workers. |
| `ORBIT_APPROVAL_WAIT_SECONDS` | `900` | How long one approval request stays open. Forwarded to the workers the launcher starts; set it identically on the others. |
| `ORBIT_WORKER_AUTH_SECRETS` | `orbit-opencode-auth*,orbit-pi-auth*` | Allowlist for `authSecretName`: comma-separated exact names or `prefix*` patterns (empty allows none). Read by both the API (rejects on save) and the launcher (refuses at launch). Helm: `launcher.authSecrets`. |
| `ORBIT_WORKER_TOOLS` | `utility` | Catalog tools a profile may add: comma-separated slugs and classes (`utility`, `infrastructure`), `all` or `none`. Read by the API (rejects on save) and the launcher (refuses at launch). Helm: `launcher.tools.allowed`. |
| `ORBIT_LAUNCHER_TOOLS_IMAGE` | unset | The `orbit-worker-tools` image the tools are copied from. A launch that asks for tools fails without it. Helm sets it from `launcher.tools.image` and `launcher.tools.tag`. |
| `ORBIT_OPENCODE_AUTH_EXPORT` | unset | Path of the OpenCode auth export when the launcher runs on the Docker host itself (Docker launches). For a launcher in a container set `ORBIT_OPENCODE_AUTH_HOST_PATH` instead, and leave this unset. |
| `ORBIT_OPENCODE_AUTH_HOST_PATH` | unset | The same file as the Docker daemon sees it on the **host**; the daemon mounts this path into worker containers. |
| `ORBIT_PI_AGENT_DIR` | unset | Pi agent directory when the launcher runs on the Docker host itself (Docker launches). For a launcher in a container set `ORBIT_PI_AGENT_HOST_DIR` instead, and leave this unset. |
| `ORBIT_PI_AGENT_HOST_DIR` | unset | The same directory as the Docker daemon sees it on the host. |
| `ORBIT_DOCKER_USER` | `10001:10001` | `--user` for Docker launches; empty keeps the image's user. Invalid values keep the default. |
| `ORBIT_DOCKER_PIDS_LIMIT` | `4096` | `--pids-limit` for Docker launches; `0` disables it. |
| `ORBIT_DOCKER_HOST_GATEWAY` | `auto` | Map `host.docker.internal` to the Docker host: `auto` only when the API URL uses that name, `true` always, `false` never. |

## Security model

- The API stores launch intent and calls `POST /launches` on the launcher with a
  bearer token (`ORBIT_LAUNCHER_TOKEN`).
- The launcher validates the token (compared in constant time), then runs
  `kubectl create -f -` with the workload manifest (Deployment for long-lived profiles,
  Job for single executions). It does not start when `ORBIT_LAUNCHER_TOKEN` is unset or
  empty.
- Worker pods receive `ORBIT_WORKER_TOKEN` (a scoped worker token minted for that
  launch). The token and all worker-profile env values are stored in a per-launch Secret
  (`<workload>-env`, labelled `orbit.launch-id`) and referenced with `secretKeyRef`; they
  never appear as plain `value` in the Job/Deployment spec. The launcher sets the workload
  as the Secret's owner, so the Secret is garbage-collected when the workload is deleted
  (stop, Job TTL). A stop also deletes the Secret itself. It is immutable. The Secret is created right after the workload with the
  owner reference already set (pods wait for it), so the launcher needs only
  `create`/`delete` on `secrets`.
  Secrets are only as private as your cluster's etcd: enable encryption at rest.
- A worker profile's env may not set the variables the launcher sets for the worker:
  `ORBIT_API_URL`, `ORBIT_WORKER_TOKEN`, `ORBIT_WORKER_ID`, `ORBIT_WORKER_PROFILE_ID`,
  `ORBIT_WORKER_HARNESSES`, `ORBIT_WORKER_TARGET`, `ORBIT_EXECUTION_DRIVER`,
  `ORBIT_SINGLE_EXECUTION_ID`, `ORBIT_MAX_APPROVAL_WAIT_SECONDS`,
  `ORBIT_APPROVAL_WAIT_SECONDS`, `ORBIT_WORKSPACE_ROOT`, `ORBIT_TOOLS_VOLUME` and `HOME`. The API refuses a new value for them when a profile is
  saved and the launcher refuses them at launch, so a profile cannot send a worker and its
  token to another host. A profile saved with one before this rule can still be edited
  (the stored value is kept like any other env value) but does not launch until the env
  is saved without it. The launcher also refuses the outbound policy (`ORBIT_OUTBOUND_MODE`,
  `ORBIT_OUTBOUND_ALLOW_PRIVATE`, `ORBIT_OUTBOUND_ALLOWED_HOSTS`): it hands its own on to
  every worker it starts. In the pod env the profile's entries come first and the launcher's after
  them. Profile env that is not a map of names to strings also fails the launch.
- A worker profile's `authSecretName` is mounted into the pod, so it is restricted to the
  installer's allowlist (`ORBIT_WORKER_AUTH_SECRETS` / `launcher.authSecrets`): a valid
  Kubernetes name that matches an allowed exact name or `prefix*`. The API rejects other
  names; the launcher refuses them again at launch (it cannot read Secrets, so the check is
  by name, not by label). Profiles saved before this rule that name another Secret fail to
  launch until the name is added to the allowlist or the profile is changed.
- The allowlist says which Secrets are harness auth, not whose. A profile editor who is
  not an Owner or Admin may keep a profile's current Secret, clear it, or reuse a Secret
  that is already bound to another profile they manage; binding any other Secret (for
  example another team's `orbit-pi-auth-team-b`) returns `403` and needs an Owner or
  Admin.
- Docker launches pass the same values through a 0600 `--env-file` that is deleted right
  after `docker run`; nothing secret is in argv. `docker inspect` on the host still shows
  container env, so protect Docker socket access.
- The token is revoked when the launch stops or fails, and, for single-execution launches,
  three minutes after the execution reached a terminal state (the API checks every 15 s).
  In that time the worker can repeat a report whose answer it did not get.
- Worker pods set `automountServiceAccountToken: false`; they have no Kubernetes API access.
- NetworkPolicies: with `networkPolicy.enabled=true` (on in `values-prod.example.yaml`,
  needs a CNI that enforces them) only the API reaches the launcher (8090), the bundled
  PostgreSQL (5432) and NATS (4222); launched and fixed worker pods accept no
  connections and may connect only to DNS, the API and addresses outside
  `networkPolicy.worker.egressExcept` (private, CGNAT and link-local ranges by default).
  Add private Git hosts or model servers with `networkPolicy.worker.extraEgress`.
  The API's egress policy always allows DNS and the bundled database, NATS and launcher;
  add services the API must reach itself, such as an on-premises Exchange server for the
  connection test, with `networkPolicy.api.extraEgress`.
- Docker launches run with `--cap-drop ALL`, `--security-opt no-new-privileges`, a PID
  limit, the image's `orbit` user (`10001:10001`) and the profile's CPU and memory
  limits. `host.docker.internal` is mapped only when the API URL uses it. See
  `ORBIT_DOCKER_USER`, `ORBIT_DOCKER_PIDS_LIMIT` and `ORBIT_DOCKER_HOST_GATEWAY` above.
- The launcher never exposes kubectl or the Docker socket to the API or web app.

## Replicas and worker identity

A long-lived Kubernetes Deployment renders the setup's `replicas` count (1–20). Every
Deployment pod gets `ORBIT_WORKER_ID` from its pod name via the downward API, while a
single-execution Job keeps the launch id used by its claim. All replicas use the launch's
token; stop, relaunch and revocation cover every replica. A pod failure does not fail the
launch while another replica is running, and a launch fails only when no replica is
healthy. The worker licence limit sums replicas across active launches. Docker and local
targets refuse more than one replica. Autoscaling is not built in.

### Terminating polling workers

On SIGTERM or Ctrl-C a polling worker stops sending claims. An already sent
claim may still return. The worker keeps heartbeating and honours explicit
execution cancellation while active runs finish. After
`ORBIT_WORKER_DRAIN_SECONDS` (default 8, zero for immediate interruption),
it interrupts remaining runs and reports `worker_shutdown` for unfinished
work. Single-execution Jobs still interrupt immediately on termination.

Waiting for approval uses the same drain budget. If the deadline expires,
the worker stops the harness and its children without consuming the pending
decision. An explicit cancellation still interrupts the wait immediately.
Run `cargo test -p orbit-worker --test drain` to exercise both paths with a
scripted CLI and a loopback API.

Allow more than drain time plus `ORBIT_WORKER_SHUTDOWN_GRACE_SECONDS`
(default 15) plus four seconds for final reporting and deregistration.
The defaults budget 27 seconds within a 30-second Kubernetes grace period.
Include any preStop duration and scheduling margin in
`terminationGracePeriodSeconds`. Retain the worker credential until exit.

The default of 8 seconds is shorter than most real runs, so a rolling upgrade fails the
runs a fixed worker holds. To let runs of up to ten minutes finish, set the variable for
the chart's fixed workers and raise the grace period with it:

```yaml
extraEnv:
  - name: ORBIT_WORKER_DRAIN_SECONDS
    value: "600"
terminationGracePeriodSeconds: 630
```

A forced kill, unreachable API or lost claim response can still require
control-plane reconciliation. Check pending effects before retrying.

Run `cargo test -p orbit-worker --test drain` on Unix to exercise process
termination against a scripted control plane.

## Custom CA certificates

When `caCertificates.enabled=true`, the chart passes the CA Secret name/key to the API
(`ORBIT_CA_SECRET_NAME`, `ORBIT_CA_SECRET_KEY`). The launcher mounts that Secret into every
worker Pod/Job at `/etc/ssl/certs/ca-bundle.crt` and sets `SSL_CERT_FILE`,
`REQUESTS_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS` and `GIT_SSL_CAINFO`. This covers harnesses that
use the system store (Rust workers), Node/Bun-based harnesses (OpenCode) and git, which in
the Debian-based worker images does not read `SSL_CERT_FILE`. The worker passes the two
`GIT_SSL_CA*` variables to the git commands it runs and to the harness process.

The worker pod needs read access to the Secret; the launcher itself does not read it.

## Launch status and lifecycle

Status is mapped by pure functions in `services/launcher/src/mapping.rs` from
`kubectl get deployments,jobs,pods -l orbit.launch-id=<id> -o json` (Kubernetes) or
`docker inspect` (Docker).

| Observed | Status | Message | Termination reason |
|---|---|---|---|
| Container terminated with `reason: OOMKilled` (Docker: `State.OOMKilled`) | `failed` | OOMKilled + memory limit | `worker_oom` |
| Pod `status.reason: Evicted`, or a terminated container with `reason: Evicted` | `failed` | eviction + node message | `worker_evicted` |
| Pod phase `Unknown`, or `NodeLost` / `NodeNotFound` / `NodeUnreachable` / `NodeAffinity` | `failed` | pod lost + reason | `worker_lost` |
| Exit code 137 without `OOMKilled` | `failed` | SIGKILL, explicitly not OOM | `worker_exited` |
| Any other non-zero exit | `failed` | exit code + reason | `worker_exited` |
| Deployment pod running after an earlier OOM restart | `running` | hint: OOMKilled earlier, restart count | none (still live) |
| CrashLoopBackOff, or any waiting error below after the container already ran | `failed` | reason, restart count, last termination | from `lastState.terminated`, else `worker_exited` |
| ImagePullBackOff, ErrImagePull, InvalidImageName, CreateContainerConfigError, CreateContainerError, RunContainerError with no `lastState` (the container never ran) | `failed` | reason, restart count, waiting message | `worker_did_not_start` |
| CreateContainerConfigError for the launch's own missing `orbit-worker-<launch>-env` Secret on first start, less than 120 s after the pod was created | `starting` | none | none |
| Deployment with a terminal pod (for example evicted, phase `Failed`) and a live replacement pod | from the replacement (`running` / `starting`) | none | none |
| ContainerCreating / pending / not ready | `starting` | none | none |
| Job `Complete` | `stopped` | none | none |
| Job `Failed` condition (e.g. DeadlineExceeded, BackoffLimitExceeded) | `failed` | condition reason + message, container cause | container cause, else `Evicted` → `worker_evicted`, `DeadlineExceeded`/`BackoffLimitExceeded` → `worker_exited`, otherwise `worker_lost` |
| Workload not found (stopped, or Job removed by TTL) | `stopped` | none | none |
| `kubectl get` or `docker inspect` itself fails | `starting` | read error (never terminal) | none |
| Docker `exited` code 0 / non-zero | `stopped` / `failed` | exit code | none / `worker_exited` |
| Docker `dead` or `paused` | `failed` | container state | `worker_lost` |

The launcher needs the workload UID to set the env Secret owner reference.
During that gap, compare the pod's `metadata.creationTimestamp` with its
`state.waiting.message`. Only the exact missing Secret for the pod's launch
label qualifies. At the first observation at or after 120 seconds, the same
error becomes `worker_did_not_start`. Polls never reset the deadline. Missing
keys and unrelated Secrets fail immediately. The launcher needs no Secret read access.

A `failed` mapping also carries a structured `termination` object
(`orbit_contracts::WorkerTermination`) in `GET /launches/{id}`: `reason`, `workerName` (pod or
container name), `restartCount`, `terminatedAt`, `exitCode` and a short `detail` such as
`OOMKilled`. It never contains env, command lines or logs. The API turns it into the
execution error (`data.code` = the reason), an `error` execution event, an audit entry, and
a terminal team step/run/queue item with no automatic rerun. The exception is
`worker_did_not_start`: nothing ran, so only runs still `dispatched` to that worker end, marked
retryable, and the team poller keeps its normal queue retry. Older launchers that only send
a human-readable `error` naming "OOM" or "OOMKilled" as a word are still understood as
`worker_oom` (text such as "room" does not match).

The API only refreshes launches that are `pending`, `starting` or `running`, so a terminal
status it has already stored (for example `failed`) is never overwritten by a later
"not found" `stopped` after the Job TTL (300s) removes the Job. A Job that fails and
expires before the API polls it is still reported `stopped`; the API polls on every
launch read and, in the background, every 15 seconds across the whole installation, four
launches at a time, so the TTL leaves a five-minute window.

Lifecycle:

- Single-execution Jobs set `activeDeadlineSeconds` to the execution timeout plus the
  approval budget plus 300s (the API sends `timeoutSeconds`). The approval budget is
  `ORBIT_MAX_APPROVAL_WAIT_SECONDS` (default 3600): the most time a run may spend paused
  for human approvals, whose wait does not count against the run timeout. The launcher
  forwards the value to the single-execution pod or container so the in-run broker
  enforces the same budget; set it identically on the worker. Without a timeout the launcher uses
  `ORBIT_LAUNCHER_JOB_DEADLINE_SECONDS` (default 7200).
- Single-execution Docker containers are not started with `--rm`, because status
  (exit code, `OOMKilled`) and logs are read after exit. They are labelled
  `orbit.single-execution=true`, and those that ended longer ago than
  `ORBIT_LAUNCHER_DOCKER_RETENTION` (default `1h`) are removed on the next single-execution
  launch; `stop` still removes them.
- The launcher pulls a missing Docker image before it starts the container. The API waits 20
  seconds for a launch; the pull goes on after that, so launch again when it has finished.
- `stop` answers an error when the workload could not be removed, and the launch stays live so
  you can stop it again. A workload that is already gone counts as removed.
- When a launch fails or gets no answer, the API asks the launcher to remove whatever it had
  created, within 15 seconds. While that does not work it tries again, less and less often,
  down to once a day.
- The launcher image runs as UID 10001. Under Compose the socket needs a group: set
  `DOCKER_GID` (`stat -c %g /var/run/docker.sock`) on Linux; the default `0` suits Docker Desktop.
- Worker pods have no health endpoint, so no probes are set on them.

### Stopping a polling launch

The launcher and the API need the same version for this
([Upgrade](backup-and-upgrade.md#upgrade)). For a starting or running polling launch
with a runtime ID, the API requests `POST /launches/{id}/drain` and waits
up to 45 seconds. The launcher checks the launch label before stopping a
named workload. Kubernetes uses foreground deletion with a 35-second wait.
Docker sends the configured stop signal and allows 30 seconds before a forced
stop. Keep worker shutdown budgets within those limits.

An older launcher, missing ownership proof, a denial or a timeout leaves the
stop unconfirmed. Verify the workload and retry or reconcile it. The API does
not fall back to forced removal on a failed drain. Single-execution cancellation,
pending creation and cleanup of ended launches keep the existing stop path.

### Without permission to list

When the API server answers the label query with `Forbidden`, the launcher reads the
Deployment by its exact name, and then the Job if there is no Deployment:

| Observed | Status | Message |
|---|---|---|
| Deployment with a ready replica | `running` | none |
| Deployment not ready | `starting` | the `ReplicaFailure` or failed `Progressing` condition, if any |
| Job | as in the table above, from the Job's own conditions | condition reason |
| Neither exists | `stopped` | none |
| Either cannot be read, and the other was not found | `starting` | read error (never terminal) |

Pods are not visible on this path, so a worker that crashes or cannot pull its image stays
`starting` instead of `failed`, and there is no `OOMKilled` or eviction detail. Stop the
launch to end it.

## Verifying termination handling on a cluster

The mapping rules are unit-tested against `kubectl`/`docker inspect` fixtures in
`services/launcher/src/mapping.rs`, and the API side (execution error, event, team
finalization, audit) against a mock launcher in `crates/orbit-api/tests/api_integration/`.
For a real runtime, use an authorized disposable namespace with launch
safeguards already in place. Do not enable a launcher just to run these checks
on a fixed-worker installation.

### Observe a single execution

1. Use a disposable read-only task with a unique marker. Record the expected
   result privately. Collect the launch identifier from the execution. Check
   the image and resource limits against the exact selected profile.
2. While the Job exists, run the observer below. It reads Job and pod specs
   and requests only the owner metadata in the output for the exact environment
   Secret. Kubernetes still requires get permission on that Secret. Keep this
   permission with the authorized operator, never the launcher or worker.
3. Check execution outcome and the expected broker invocation separately.
   Confirm that the result contains the marker and a second isolated execution
   has no access to the first workspace or credentials. Verify the launch
   record and token revocation before and after the Job TTL expires.

```sh
python3 scripts/helm/observe-job.py --context "$CONTEXT" --namespace "$NAMESPACE" \
  --launch "$LAUNCH_ID" --wait 420
```

A successful Job can correspond to a cancelled execution. Conversely, worker
death can leave an outstanding effect. Before retrying, correlate the launch,
execution, approval and remote result. If the receiver cannot confirm the effect,
hold for reconciliation. Never use pod completion alone as a retry signal.

| Observation | Operator action |
|---|---|
| No Job after submission | Check recorded launch intent and scoped admission events. Do not create a replacement manually |
| Pending or missing image | Check the selected platform digest, pull access, quota and scheduling conditions. Correct the cause before another launch |
| Missing auth Secret | Restore the approved reference. Never substitute platform or launcher credentials |
| Approval pending during interruption | Check approval state and execution ownership before resuming. Verify exactly one intended result |
| Worker or control plane interrupted | Reconcile the original launch ID and persisted outcome before considering another attempt |
| Terminal record and expired TTL with objects left | Check owner UIDs and deletion conditions. Escalate to the namespace owner. Do not delete by prefix or drain nodes |

For a controlled failure in an empty disposable installation only, run the
existing termination smoke check with the API endpoint and operator credential
configured privately. It deliberately creates a mock worker with a tiny memory
limit, checks the worker_oom classification, terminal launch, execution, team
step and audit record. It creates persistent test records. Keep it separate
from shared data. Run it only when that test profile is supported.

```sh
./scripts/smoke-worker-termination.sh
```

Node failure and eviction remain separate platform exercises. A namespace
operator should use the existing fixture tests and report those cases as
unobserved when the platform has not supplied evidence.
