# Packaged chart lifecycle

Use an existing, dedicated test namespace with dynamic storage and a
namespace-restricted kubeconfig. Never run an unreviewed archive. The test
does not create, label or delete namespaces, read PVs, install policies,
impersonate identities or require a ClusterRole. The workflow provisions a
short-lived identity in the disposable cluster's existing default namespace,
then uses only that identity for the chart test. Its Role covers Deployments,
ReplicaSets, pods, port forwarding, database exec, Secrets, Services, accounts,
PVCs and a ConfigMap for ownership. Keep production credentials out of this scope.

Use Python 3.11+, kubectl and Helm with the default Secret storage driver.
CI exercises Helm 3.12.3, 3.16.3 and 4.3.3 on
Kubernetes 1.32.2.
Run from the root with a new empty directory and an explicit context:

```sh
set -eu
: "${TEST_CONTEXT:?choose a disposable cluster}"
out=$(mktemp -d)
helm package deploy/helm/orbit -d "$out"
for scenario in repeat broken interrupt; do
  python3 scripts/helm/lifecycle.py --context "$TEST_CONTEXT" --namespace "${TEST_NAMESPACE:?}" \
    --package "$out"/orbit-*.tgz --case "$scenario"
done
```

The runner uses a random release name and a ConfigMap ownership marker with a UID check.
It renders a fixed-worker profile and refuses unexpected resource kinds. It uses no external model or repository. Keep the printed
archive SHA-256 with the chart, version output and elapsed results. Each case
is independent. A missing PASS line or skipped job leaves that case unverified.

- **repeat** checks launcher absence, web page, migrations and
  API readiness, creates a marker agent and issues a scoped mock worker token.
  It adds the fixed worker, repeats the same upgrade, then changes concurrency.
  Each step checks the stored agent and exact result of a fresh read-only task.
  It uninstalls, checks release objects and PVC deletion, then repeats
  with the same names. Dynamic Jobs, admission and backing PV reclamation
  require separate evidence. Namespace-only checks cannot attest to them.
- **broken** requires the API pod to report the deliberately missing image.
  An unrelated install error fails the check.
- **interrupt** delivers SIGTERM after install and requires successful cleanup.
  A hard kill cannot run cleanup. Use the ownership marker and Helm history to recover that release only.
  Never remove resources based solely on a name prefix.

For preloaded runs first stage the archive, tools and all system images.
On every eligible node load the chart's exact API, web, launcher, worker,
PostgreSQL and NATS image references for its platform. Use `--preloaded`
to forbid application pulls. The bundled dependencies use IfNotPresent,
so verify they are cached too. Set `--postgres-image` and `--nats-image`
for already staged equivalents. Block registry egress at the test boundary
for a no-download run. The runner does not fetch chart dependencies.
Connected CI exercises chart behavior only and cannot certify a disconnected site.

## Disposable HTTPS and sign-in

Run `python3 scripts/helm/proxy.py` with the lifecycle flags above and
`--case repeat`. Install Python Playwright, Chromium and OpenSSL 3 first.
Set `CHROMIUM_PATH` for an existing compatible Chromium. For fixed-release
drills only, `--preloaded` accepts `ORBIT_HELM_TEST_REGISTRY` and
`ORBIT_HELM_TEST_TAG` together for all three application images. Record the
actual image revision separately when it differs from the chart version.

| Boundary | Expected result |
| --- | --- |
| Direct API before and after upgrade | Spoofed forwarded headers cannot change the configured HTTPS callback |
| Browser → loopback forward → temporary TLS Service → web → API | Only the trial origin is accessible. The proxy replaces forwarded headers and denies worker, launcher, metrics and MCP paths |
| Browser → authorization → callback, API → issuer | One-use PKCE exchange, authenticated API, no browser cookies, sign-out clears the local token |
| Guide and work at 360 and 1280 pixels | No horizontal overflow. A new execution yields a matching SSE snapshot before and after a client disconnect |

The synthetic issuer uses throwaway credentials. Keep traces private. Python
checks the CA and hostname including a wrong-host refusal. Chromium allows
the ephemeral leaf public key for this process only. This exercises the
configured edge, without certifying browser trust stores, a real ingress
controller or site policy. Run `node --test scripts/helm/ingress.test.mjs`
for invalid origins, TLS configuration and path refusals.

## Certificate rotation

Run `python3 scripts/helm/trust.py` with the same repeat flags. Use an
OpenSSL with `x509 -not_before` and `-not_after` for the expired leaf.
The fixture creates synthetic GitLab connections and temporary private CAs.

| Mounted roots | Old endpoint | New endpoint | Wrong hostname or expired leaf |
| --- | --- | --- | --- |
| Old, including after Secret replacement before rollout | pass | refuse | refuse |
| Overlap after rollout | pass | pass | refuse |
| Malformed after rollout | refuse | refuse | refuse |
| New after recovery rollout | refuse | pass | refuse |

Check each row through the API connection test and the fixed worker's
Git and curl clients. A mock task proves worker recovery independently.
These checks leave broker calls inside launcher-created Jobs to a separate
exercise. Use only a disposable release and synthetic endpoints.
