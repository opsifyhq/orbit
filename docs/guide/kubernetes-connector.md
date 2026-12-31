# Kubernetes connector

Cluster inspection and controlled recovery for agents: list
namespaces/pods/deployments/statefulsets/configmaps/RBAC/events, read pod details and
bounded logs, restart a deployment or delete a pod. Secrets are available only through
explicitly granted `secrets.list`/`secrets.get` capabilities. No arbitrary apply, exec or
port-forward.

## Connection

Add a **Kubernetes** connection under **Connections → New connection** (see
[Connections](connections.md)). The connection form has an **Authentication** dropdown:

- `service_account` (preferred): paste a reader ServiceAccount token as the credential and
  set `apiServer` (in-cluster: `https://kubernetes.default.svc`).
- `kubeconfig`: upload or paste a kubeconfig as the credential. ORBIT uses the
  selected/current context and supports static `token` or `client-certificate-data` +
  `client-key-data` auth. It **rejects** `exec` auth plugins and
  `insecure-skip-tls-verify`. Set `context` to choose a context other than the current one.

The namespaces field is comma-separated in the form and stored as an array. The
connection also stores `defaultNamespace`, an optional public `caCert`,
`timeoutSeconds` (default 20) and `maxLogBytes` (default 200000). Allowlists are enforced
by ORBIT as well as RBAC, and an empty list denies:

- `allowedResources` is normally derived from the selected capabilities, and the web form
  derives it again on every save, so adding `pods.logs` later adds `pods/log` and removing
  capabilities shrinks the list. A non-empty value in Advanced config that differs from what
  the saved capabilities derive is an explicit override and is kept. The form shows the
  list that will be saved.

- `namespaces` empty: only `defaultNamespace` may be used; with neither set, every
  namespaced tool is refused. Use `["*"]` to let the kubeconfig/RBAC decide which
  namespaces are reachable. `namespaces.list` returns only allowed namespaces unless the
  wildcard is set.
- `allowedResources` empty: every tool is refused.

For example:

```json
{
  "authMode": "service_account",
  "apiServer": "https://kubernetes.default.svc",
  "namespaces": ["payments", "payments-staging"],
  "defaultNamespace": "payments",
  "allowedResources": ["pods", "pods/log", "events", "deployments"]
}
```

> Empty `namespaces` and `allowedResources` lists allow nothing. When an agent gets "not
> allowed on this connection", add the namespaces and resources it needs to the connection.

Pod, deployment and statefulset results have container `env[].value` and the
`kubectl.kubernetes.io/last-applied-configuration` annotation replaced with `[redacted]`,
so plain environment values in a manifest do not reach the agent. `valueFrom` references
(Secret or ConfigMap name and key) are kept.

`secrets.list` returns names and metadata with `data`/`stringData` removed. `secrets.get`
returns the selected Secret's base64-encoded `data` to the agent, but the execution event
log stores only a redacted marker; grant it only to agents that need the value, keep the
connection namespace-scoped, and prefer a dedicated ServiceAccount plus approvals.
ConfigMap data is returned as-is because it is ordinary configuration.

Object names must be Kubernetes names (lowercase letters, digits, `-` and `.`, starting and
ending with a letter or digit) and namespaces must be DNS labels, so `.`, `..` and empty
values are refused before any request. `defaultNamespace` and every `namespaces` entry
(other than a standalone `*`) are checked the same way when the connection is saved.

## Test connection

The connection **Test** button parses the credential and connects to the API server. It
first lists the namespaces visible to the credential; if that returns 403 it probes a
bounded pod list in the configured/default namespace. A kubeconfig scoped to one namespace
therefore tests successfully without cluster-wide `list namespaces` RBAC. Unsupported
kubeconfig auth, rejected TLS settings and RBAC failures return a readable message. Only
a Kubernetes `Status` message is passed on; any other response body is reported by its
status code alone, so a misdirected `apiServer` cannot be read back through the test. The
result is stored as the connection's check status. The check is advisory: a failed test marks the connection
"Check failed" (status `error`), but runs do not check that status, so agents keep using
the connection, and testing again after a fix sets it back to connected. A test never
overwrites an `expired` or `revoked` status.

The same parser and client are shared by the API (test) and worker (tool calls), so a
connection that tests successfully behaves the same during an execution.

## Capabilities

`namespaces.list`, `pods.list`, `pods.get`, `pods.logs` (tail/previous, capped),
`deployments.list`, `deployments.get`, `statefulsets.list`, `statefulsets.get`,
`configmaps.list`, `configmaps.get`, `roles.list`, `roles.get`, `rolebindings.list`,
`rolebindings.get`, `secrets.list`, `secrets.get`, `events.list`.

Four more reads summarize a namespace instead of returning raw objects:

- `deployments.inventory`: desired template images and replica targets, including
  deployments scaled to zero.
- `workloads.inventory`: pod container images, runtime identities and coverage.
- `pods.log_signals`: classifies bounded current or previous container logs into signal
  categories without returning the raw messages.
- `pods.revision_signals`: the same, only for a pod whose UID, template revision and
  container identity match the request.

Recovery capabilities are explicit external side effects:

- `deployments.restart`: patches `kubectl.kubernetes.io/restartedAt` on the pod template,
  which triggers a normal rolling restart.
- `pods.delete`: deletes one pod so its Deployment/ReplicaSet recreates it. Any pod in an
  allowed namespace can be deleted; ORBIT does not check that the pod is stuck, so limit
  it with approvals and RBAC. `gracePeriodSeconds` is optional (0–300); without it the
  pod's own `terminationGracePeriodSeconds` applies, as with `kubectl delete pod`, and `0`
  force-deletes. The result is `{deleted, namespace, name}`, not the deleted Pod.

They follow autonomy and approvals like any other write: L3 asks, L4 with `auto`
approval runs immediately, and tool policies can deny them. The connection-level
`allowedResources` allowlist still applies; the UI derives it from the selected
capabilities.

## RBAC example

Read-only: `deploy/examples/kubernetes-reader-rbac.yaml`.

Recovery (delete pods and patch deployments in one namespace):
`deploy/examples/kubernetes-recovery-rbac.yaml`.

Do not grant `pods/exec`, port-forward, arbitrary create/patch or cluster-wide access. Add
`secrets` read permissions only for agents that explicitly need `secrets.get`; a Secret
read can expose every key in that Secret.

### Minimum access for a Deployment investigation

Use separate identities in an existing namespace. Check the effective grants
of each identity before enabling it. This matrix describes prerequisites.
A valid contract alone does not establish worker isolation or enable dispatch.

| Identity | Allowed access | Refuse or disable when |
| --- | --- | --- |
| Launcher | Only the configured worker lifecycle permissions | A workload would inherit launcher credentials |
| Observer | Get only the named Deployment | Access is denied, the cursor is stale or ownership cannot be established |
| Investigator | Get the named Deployment, list and get pods, list ReplicaSets and events, get pods/log | No isolated reader, wildcard namespace or ambient kubeconfig |
| Recovery | No credential in this path | Always disabled during diagnosis |

Use a dedicated worker setup without a mounted service-account token,
host paths, credential helpers, privileged containers or unrestricted tools.
Restrict egress to the required services. Verify these controls with the
platform owner. Kubernetes list access can expose every object of that type
in a namespace. A label selector is not an authorization boundary. Omit log
access unless needed and keep raw logs, event messages, environment values
and credentials out of evidence. A denied read leaves coverage incomplete.
Never retry it with the launcher or recovery identity.

### Observe one Deployment

ORBIT can watch one Deployment and open an incident when it stays unready for 30 seconds.
This is set up through the API and with a second worker process; there is no form for it.
The observer only reads. It never calls a model and cannot change a workload.

**Upgrading an existing observer.** Pause the responsibility before upgrading.
Apply the migrations and finish upgrading every API replica before updating the
web app. Restart observers on the matching worker image, check their read grants
and resume the duty. Wait for a fresh healthy interval before resolving incidents.
During a mixed rollout an older API can accept previous evidence or ignore recent
page cursors. If rolling back clients, roll back the web app first.

A *responsibility* is a standing duty that ORBIT stores: who owns it, which agent or team it
is for, what it is about and which actions it may use
([ADR 0025](../decisions/0025-owned-responsibilities.md)). Here it names the Deployment to
watch.

You need an Owner's token: binding the observer needs `audit:read`, `triggers:write`,
`executions:create`, `settings:write` and the Owner or Admin role, and only the owner of the
responsibility can do it. Every API replica and the worker must have the same version
([Upgrade](../development/backup-and-upgrade.md#upgrade)).

1. **Prepare the identity.** Give a dedicated observer service account only
   namespace-scoped `get` on the named Deployment. Keep its token outside ORBIT's agent
   settings.
2. **Prepare the connection and the worker setup.** The Kubernetes connection must have the
   same HTTPS `apiServer` as the request below, and must list the namespace in `namespaces`
   and `deployments` in `allowedResources`. Create a dedicated worker setup and issue a
   worker token for it ([Start a worker by hand](worker-profiles.md#start-a-worker-by-hand)).
3. **Create the responsibility** with `POST /api/v1/responsibilities`. Choose a new UUID for
   `occurs.source`. `tenant` is the id of your organization and `owner` your user id, both
   from `GET /api/v1/me`. The `uid` is the Deployment's `metadata.uid`:

   ```json
   {
     "spec": {
       "contract": 1,
       "tenant": "<organization UUID>",
       "name": "Checkout health",
       "owner": "<your user UUID>",
       "actor": { "kind": "agent", "id": "<agent UUID>" },
       "subjects": [
         {
           "kind": "cluster_resource",
           "resource": {
             "tenant": "<organization UUID>",
             "cluster": { "server": "https://k8s.example.com:6443" },
             "namespace": "shop",
             "group": "apps",
             "kind": "Deployment",
             "name": "checkout",
             "uid": "<Deployment UID>"
           }
         }
       ],
       "goal": {
         "kind": "health_investigation",
         "question": "Why is the checkout Deployment not ready?",
         "maxFindings": 5
       },
       "evidence": [
         { "id": "state", "evaluator": "resource_read.v1" },
         { "id": "findings", "evaluator": "artifact_stored.v1" }
       ],
       "actions": [
         { "capability": "kubernetes.deployments.get", "effect": "read", "approvalRequired": false }
       ],
       "connections": ["<connection UUID>"],
       "occurs": { "by": "source", "source": "<new source UUID>" },
       "budgets": { "attemptsPerOccurrence": 2, "minutesPerAttempt": 30, "occurrencesPerDay": 24 },
       "escalation": {
         "afterFailures": 3,
         "notify": [{ "kind": "user", "id": "<your user UUID>" }]
       },
       "retention": { "historyDays": 365 }
     }
   }
   ```

   Name exactly one connection and one Deployment, and no action that needs approval. This
   action, `kubernetes.deployments.get`, is required even on previously bound versions.
   A duty without it stops observing after upgrade. To restore observation, publish
   a corrected version with a new source UUID and bind it. The
   [incident report](#deliver-a-read-only-incident-report) needs more.
4. **Bind the observer.** Send `{"version": 1, "profileId": "<worker setup UUID>"}` to
   `POST /api/v1/responsibilities/{responsibility_id}/observe-deployment`. The answer is the
   source UUID. Sending the same request again is safe.
5. **Write the settings file** on the machine that runs the observer, readable only by the
   worker's user:

   ```json
   {
     "source": "<source UUID>",
     "tokenFile": "/run/observer/token",
     "caFile": "/run/observer/ca.crt",
     "target": {
       "connection": "<connection UUID>",
       "server": "https://k8s.example.com:6443",
       "namespace": "shop",
       "name": "checkout",
       "uid": "<Deployment UID>"
     }
   }
   ```

   `caFile` is optional. `target` must match the responsibility exactly. Never mount a
   credential that can install or change anything.
6. **Start the observer.** Set `ORBIT_DEPLOYMENT_SETTINGS` to the path of that file, set
   `ORBIT_API_URL` and `ORBIT_WORKER_TOKEN` as for any worker, and run
   `orbit-worker observe-deployment`. A second observer can stand by. Give each its own
   `ORBIT_WORKER_ID`.

The two JSON examples follow the request and the types that ORBIT's tests use; replace every
value in angle brackets.

**How it decides**

- The default observer uses a named GET every five seconds. To opt in to
  earlier notification, add `"watch": true` to the settings file and allow
  `list` and `watch` on Deployments with `resourceNames` restricted to that name.
  Both requests use a `metadata.name` field selector. Do not grant a namespace-wide
  list to work around a denial. Each cycle waits two seconds, watches for up
  to three seconds, then samples a fresh list even when the watch is quiet.
  The reader uses the collection version and rejects a replacement UID.
  An expired version records a gap and restarts the window with a new list.
  A new worker lists from scratch and uses the durable readiness window.
  This option covers the named Deployment only. Pod and warning correlation
  still uses bounded snapshots during diagnosis.
- More than ten seconds between two readings is a gap,
  and the count of unready seconds starts again.
- After 30 unready seconds ORBIT opens one incident and stores one investigation request with
  it.
- For five minutes after a request, a new failure opens an incident but is marked `cooldown`
  and starts no investigation. The same holds, marked `budget_exhausted`, once
  `occurrencesPerDay` requests were made in the last 24 hours.
- A failed read never counts as recovery. After one the observer waits ten seconds, connects
  again and goes on from the last stored position.
- Only one observer holds the source at a time. When it stops, another takes over from the
  stored position.
- A Deployment that was deleted and created again has another UID. Make a new version of the
  responsibility with a new source UUID.
- Publishing a new version stops observation under the previous version and releases
  the target. Bind the new version with a fresh source UUID even when the Deployment UID
  stays the same. Update the worker settings and restart the observer. The old source,
  incidents and receipts stay with the previous version. Retirement also releases
  the target. A paused duty keeps its reservation.
- Resolving an incident requires an active observer and 45 seconds of fresh, unbroken
  health on that source after the most recent read failure or resume. An old source
  cannot use a replacement's observations to claim recovery.

**Follow and control it**

- `GET /api/v1/incidents/deployments/{source}` shows the last reading, whether it is stale,
  gaps, the last failure and the latest 50 openings. It needs `audit:read` and the Owner or
  Admin role. `/api/v1/incidents/{id}/history` follows one incident.
  Inspect `checkpoint` for the source version, admitted sequence, position presence,
  duty state, source pause, lease expiry, last catch-up, source resume, last gap
  and rejection count and time. A pause preserves the position. Compare sequences
  only within a source. The raw cursor stays private. A catch-up time records the
  reader's last confirmation and cannot prove that the current sample is fresh.
  Check `active` and `stale` before relying on a reading.
- **Pause** and **resume** the responsibility (`POST …/pause`, `…/resume`) to stop and start
  the readings.
- In an incident a person can take ownership, raise the severity to critical and resolve it.
- An investigation request alone does not prove that anything ran or that anyone was told.

### Deliver a read-only incident report

The optional `readiness.v1` collector runs inside the observer worker. It
does not run the assigned agent's model, code or tools. It has no write
operation. Keep this option off for duties that require an agent harness,
a different receiver, or a more detailed assessment.

For this option use a dedicated service account with namespace-scoped GET on
the named Deployment, GET and list on pods, list on ReplicaSets and events, and
GET on pods/log. The worker takes the desired image from the same Deployment
read that checked its generation. Listing exposes namespace-wide metadata to the worker. Use an
isolated namespace when that scope is too wide. Grant no Secret permission.
In the connection's **Advanced config**, set `allowedResources` explicitly
to `["deployments", "replicasets", "pods", "pods/log", "events"]` for this
dedicated reader. Selecting connector capabilities alone leaves out
`replicasets`. Include each of the following read actions
in the approved duty version with the `kubernetes.` prefix.

- `deployments.get` and `deployments.inventory`
- `replicasets.list`, `pods.list`, `pods.get` and `workloads.inventory`
- `events.list` and `pods.revision_signals`

The ReplicaSet allowance covers the fixed controller join only. It adds
no generic tool. Before starting diagnosis, check
`GET /api/v1/incidents/deployments/{source}`. Expect `active: true`,
`diagnosis.dutyPermitted: true` and an empty `diagnosis.missingResources` list.
If the duty lacks permission, review its actions and evidence requirements.
If resources are missing, review the connection scope with its owner.
These checks cover saved configuration only. Verify the service account's
actual reads separately.

Keep `tokenFile` scoped to the named Deployment. Set a separate top-level
`investigatorTokenFile` for the investigator account and configure a `diagnosis` object
containing `revision` (40 hex characters) and `imageDigest` (`sha256:` and
64 hex characters). These are declarations. Verify the running worker
independently when qualifying a deployment. Leave the field absent for
observation alone.

**Upgrade:** Before restarting a worker configured for diagnosis, add
`investigatorTokenFile`. Without that setting the new worker refuses to start.
An unreadable, empty or identical investigator token blocks new diagnostic claims
while observation continues. The worker reloads tokens before each attempt.
Different token strings can still represent the same principal. Verify both
identities and their effective permissions independently. Both mounts are
readable by this deterministic process. This does not isolate a general harness.

One open incident permits one diagnostic run. A worker has 30 seconds per
attempt and at most the duty's attempt budget, capped at three within 180
seconds. Loss of lease, pause, revoked scope, stale data and confirmed health
block new delivery. After resuming the duty or its source, wait for a fresh
reading and a new attempt. Already accepted reports keep their receipts.
On a read failure the worker can return a partial
assessment based on the admitted observation. It samples one owned container,
checks identity around current and previous logs and retains only counts
and fingerprints. The desired image reference and running image ID are
different kinds of identifiers. Their fingerprints do not establish drift.
Warning counts describe the returned list, not a causal or time correlation.

Open **Review → Incident review** or go through **Start work → Check namespace
access → Review incident reports of watched Deployments**. Incidents with the
most recent updates appear first. Within an incident the latest transition
appears first.
The address for one incident is `/work/kubernetes/incidents/{id}`.
The receipt endpoint is `GET /api/v1/incidents/{id}/report`. The control
plane recomputes the content digest before returning a report from the
internal owner inbox. A lost acknowledgement leaves delivery unknown until
a matching receipt is read. A missing receipt never authorizes another
notification or establishes that a human saw the report.

### Verify the accepted assessment

New internal receipts bind the content digest to the tenant, pinned target,
responsibility version, occurrence, observation, attempt, declared worker,
recipient and acceptance time. The receiver checks the binding again on
read and duplicate delivery. A mismatch returns a conflict. Investigate
stored data before any retry. The binding cannot attest to a running image
or protect against an administrator who can replace the database.

For a bound receipt, `assessment.evaluator` is `readiness.v1`. The control
plane reconstructs the report from the saved observation and typed evidence
and returns `partial` and a list of missing inputs. Complete coverage applies
only to the sampled container. An accepted partial report remains partial.
Recovery still requires subsequent healthy observations.

Receipt reads stop when the bound responsibility version’s `retention.historyDays`
has elapsed since acceptance. The API returns the same result as a missing
report. The database retains the original records and prevents redelivery.
This access cutoff does not erase stored content or backups.

During upgrade, old API replicas can only write content digests. Finish the
API rollout before relying on provenance checks. Historical reports with
`provenanceVerified: false` have no replayed assessment. Their original
delivery remains visible. Restart replay is covered by
`./scripts/test-decision-restart.sh`.

From **Start work → Check namespace access**, select the connection,
namespace and Deployment name, then **Check stored observations**.
This lookup requires connection read access and incident review rights.
It reads the latest registered sample and incident from PostgreSQL without
contacting Kubernetes. A missing observer, competing UIDs, expired lease or
stale sample leaves readiness unknown. Use the UID to check the identity
before following a historical report. **Stop reviewing** ends polling.
