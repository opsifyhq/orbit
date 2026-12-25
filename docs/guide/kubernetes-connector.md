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

> **Changed in the release after 0.27.0.** Empty `namespaces` and `allowedResources`
> lists used to allow everything the credential could reach. Connections that relied on
> that now get "not allowed on this connection" errors; add the namespaces and resources
> the agents need to the connection.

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
| Observer | List and watch Deployments, pods and warning events in scope. Read ReplicaSets if resolving ownership | Access is denied, the cursor is stale or ownership cannot be established |
| Investigator | Get the named Deployment, list and get pods, list events, optionally get pods/log | No isolated reader, wildcard namespace or ambient kubeconfig |
| Recovery | No credential in this path | Always disabled during diagnosis |

Use a dedicated execution profile without a mounted service-account token,
host paths, credential helpers, privileged containers or unrestricted tools.
Restrict egress to the required services. Verify these controls with the
platform owner. Kubernetes list access can expose every object of that type
in a namespace. A label selector is not an authorization boundary. Omit log
access unless needed and keep raw logs, event messages, environment values
and credentials out of evidence. A denied read leaves coverage incomplete.
Never retry it with the launcher or recovery identity.

## Verification

`crates/orbit-kubernetes/tests/live.rs` has opt-in tests for a real cluster. These two need
only a kubeconfig. The second creates a namespace `orbit-e2e-…` with a failing Pod and deletes
it when the test passes, so use a disposable cluster and check it after a failure:

```bash
ORBIT_TEST_KUBECONFIG="$(kubectl config view --raw --flatten --minify --context kind-orbit)" \
  ORBIT_TEST_KUBECTL_CONTEXT=kind-orbit \
  cargo test -p orbit-kubernetes --test live -- --ignored \
  client_certificate_kubeconfig_lists_namespaces \
  namespace_scan_finds_failed_pod_warning_event_and_logs
```

The other two tests in the file, `observe_existing_namespace` and
`observe_deployment_inventory`, only read. They run against a namespace you name, with the
token of an observer account, and compare what they find with counts you give them. A test
fails and names the variable when one is missing:

| Variable | Holds | Needed by |
|---|---|---|
| `ORBIT_TEST_NAMESPACE` | the namespace to read | both |
| `ORBIT_TEST_API` | the address of the API server | both |
| `ORBIT_TEST_CA` | the certificate of its CA (PEM) | both |
| `ORBIT_TEST_OBSERVER` | the observer account's token | both |
| `ORBIT_EXPECT_PODS`, `ORBIT_TEST_POD` | the number of Pods, and the name of one of them | `observe_existing_namespace` |
| `ORBIT_EXPECT_DEPLOYMENTS`, `ORBIT_EXPECT_TEMPLATES`, `ORBIT_EXPECT_ZERO_TEMPLATES` | the number of Deployments, of Pod templates, and of templates with 0 replicas | `observe_deployment_inventory` |

The second test creates a failing pod in a temporary namespace and verifies pods, warning
events and pod logs through the same client the worker uses. Verified on kind with
client-certificate kubeconfig auth.

### Observe one Deployment

This opt-in reader requires matching API and worker versions. Upgrade every
API replica first. An observation can open an investigation. It cannot change
a workload or establish recovery by closing a report.

1. Give a dedicated observer identity only namespace-scoped GET on the named
   Deployment. Keep the Kubernetes credential outside ORBIT agent settings.
   Use a separate worker token bound to the dedicated worker profile.
2. As the administrative owner, create a health investigation responsibility
   with one source UUID, one Kubernetes connection and one apps Deployment
   subject including namespace, name and UID. Use the same HTTPS API server
   in both references. Explicitly allow the namespace and deployments in
   the connection. Use a fresh source for a replacement UID.
3. POST `{"version":1,"profileId":"<profile UUID>"}` to
   `/api/v1/responsibilities/{responsibility_id}/observe-deployment`.
   The response is the source UUID. Repeating the same binding is safe.
   Changing the version stops the existing reader. A binding cannot be
   redirected or silently transferred to another version.
4. Set `ORBIT_DEPLOYMENT_SETTINGS` to the path of a protected JSON file and
   run `orbit-worker observe-deployment` with its ordinary worker API settings.
   Provide `source`, `tokenFile`, optional `caFile`, and `target`. The latter
   contains `connection` (UUID), `server`, `namespace`, `name` and `uid`.
   The local pin must independently match the registration. Use unique
   worker IDs for standby readers. Never mount an installer credential.

The reader checks every five seconds. A gap above ten seconds breaks continuity.
The 30-second failure window opens one incident and one durable investigation
request under the same lock. Admission records a five-minute cooldown and
enforces the duty budget over a rolling day. A suppressed recurrence stays
visible. The observer never invokes a model. A failed read cannot establish
recovery. Reconnects use the stored checkpoint and a ten-second retry delay.

Check `GET /api/v1/incidents/deployments/{source}` with administrative audit
access for the last observation, stale state, gaps, refusals and latest 50
openings. Follow each incident through `/api/v1/incidents/{id}/history`.
Use the responsibility pause and resume endpoints to stop and resume reads.
An operator can take ownership and raise severity to critical in an incident
transition. Resolution requires fresh sustained health for 45 seconds.
An investigation request alone proves neither execution nor notification.

### Deliver a read-only incident report

The optional `readiness.v1` collector runs inside the observer worker. It
does not run the assigned agent's model, code or tools. It has no write
operation. Keep this option off for duties that require an agent harness,
a different receiver, or a more detailed assessment.

For this option use a dedicated service account with namespace-scoped GET and
list on Deployments and pods, list on ReplicaSets and events, and GET on
pods/log. Listing exposes namespace-wide metadata to the worker. Use an
isolated namespace when that scope is too wide. Grant no Secret permission.
The connection's explicit resources must include `deployments`, `replicasets`,
`pods`, `pods/log` and `events`. Include each of the following read actions
in the approved duty version with the `kubernetes.` prefix.

- `deployments.get` and `deployments.inventory`
- `replicasets.list`, `pods.list`, `pods.get` and `workloads.inventory`
- `events.list` and `pods.revision_signals`

The ReplicaSet allowance covers the fixed controller join only. It adds
no generic tool. Configure the observer settings with a `diagnosis` object
containing `revision` (40 hex characters) and `imageDigest` (`sha256:` and
64 hex characters). These are declarations. Verify the running worker
independently when qualifying a deployment. Leave the field absent for
observation alone.

One open incident permits one diagnostic run. A worker has 30 seconds per
attempt and at most the duty's attempt budget, capped at three within 180
seconds. Loss of lease, pause, revoked scope, stale data and confirmed health
block new delivery. On a read failure the worker can return a partial
assessment based on the admitted observation. It samples one owned container,
checks identity around current and previous logs and retains only counts
and fingerprints. The desired image reference and running image ID are
different kinds of identifiers. Their fingerprints do not establish drift.
Warning counts describe the returned list, not a causal or time correlation.

Open **Start work → Check namespace access → Review incident reports**.
The address for one incident is `/work/kubernetes/incidents/{id}`.
The receipt endpoint is `GET /api/v1/incidents/{id}/report`. The control
plane recomputes the content digest before returning a report from the
internal owner inbox. A lost acknowledgement leaves delivery unknown until
a matching receipt is read. A missing receipt never authorizes another
notification or establishes that a human saw the report.
