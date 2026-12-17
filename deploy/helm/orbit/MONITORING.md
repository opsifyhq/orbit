# Diagnose a release in its namespace

A disabled discovery option does not disable /metrics. Use a dedicated
monitoring.port and a local monitoring.token.existingSecret. Protect traffic
in transit and restrict network access to scraper peers as well. A worker
must receive neither the Secret nor read access to it. Coordinate token
rotation with an API rollout and a confirmed new scrape. A static token does
not expire automatically. Verify rejection of the old credential.

| Signal | Interpretation and next check |
| --- | --- |
| API startup or liveness /healthz | process responding. Check restart counts and startup logs for migration or connection timeouts |
| API readiness /readyz | database failure returns 503. Check claims, credentials and database endpoints. A bus failure is reported as degraded and does not remove a ready API |
| web HTTP or MCP /healthz | process reachability. Verify an authenticated API operation separately |
| launcher /healthz | HTTP listener only. Compare pending launches with Jobs, worker registrations, pull and scheduling events |
| database or NATS probe | local dependency reachability. Verify a durable application operation separately |
| worker Running | check registration, queue age, execution state and actual task output |
| missing scrape | check discovery, target selection, port, policy and 401 responses before interpreting any gauge |

Use an existing namespace with an explicit context. Read access to release
pods, Services, events, PVCs and Jobs suffices for initial inspection. Use
port forwarding only if granted. Never export full manifests or Secret data.
For a Pending pod check FailedScheduling and unbound claim events first.
For ImagePullBackOff verify the digest and the selected pull Secret. A growing
launch backlog with no Jobs requires launcher and admission diagnostics.
Preserve launch IDs privately and reconcile before retrying.

In the namespace profile enable ServiceMonitor only when the platform already
serves monitoring.coreos.com/v1/ServiceMonitor and grants namespaced access.
The monitor and token reference must stay local. For offline rendering supply
`--api-versions monitoring.coreos.com/v1/ServiceMonitor` only after confirming
support. A real operator must select the monitor. Annotation discovery cannot
supply bearer credentials. Do not remove authentication to make discovery work.

Run scripts/helm/monitor.py with the lifecycle.py repeat arguments in a
test namespace allowing release-local scale, exec and port-forward. This
direct scrape checks HTTP authorization, worker denial, database interruption,
liveness, readiness and task recovery. It does not install an operator,
verify cross-namespace filtering or certify a collector.
