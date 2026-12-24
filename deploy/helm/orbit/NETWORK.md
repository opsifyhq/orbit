# Namespace connectivity checks

NetworkPolicies are additive. A permissive second policy can undo isolation.
Use an enforcing CNI and inspect the effective policies in the target namespace.
Do not infer blocked traffic from a failed application call alone.

| Source | Destination | Conditions |
|---|---|---|
| Ingress controller | Web and API service ports | Site ingress and TLS. API ingress remains open on the configured API port unless the site adds a more restrictive design |
| Web | API and internal identity provider | Allow TCP api.port and explicit identity endpoints for discovery and token exchange |
| API | Bundled PostgreSQL 5432, NATS 4222, optional launcher 8090 | Same release selectors. Set extraEgress for external databases and event servers |
| API | Internal GitLab, inference, identity provider and delivery targets | Declare each endpoint and port including redirects. No implicit public fallback |
| Fixed workers | API, approved inference and connector endpoints | Same release selector for API and explicit egress rules for the other endpoints |
| Resolver clients | Site DNS | UDP and TCP 53 to selected pods or approved addresses. Confirm upstream forwarding separately |
| Authorized scraper | API metrics port | Set monitoring.allowFrom. With allowlist outbound mode and a dedicated port the default is closed |
| Optional launcher | Kubernetes API | Only when platform controls already cover launch authority. Allow the actual routed API server address and port |
| Generated workers | API and explicitly declared destinations | Separate platform evidence needed. Namespace-only mode disables launch authority |
| Registry client | Approved registry | Node pull traffic is outside pod policy |

In allowlist mode use explicit ports and peers, disable general worker CIDRs
and restrict web egress. A CIDR covers every destination inside it. Avoid
wide ranges, port ranges or wildcard selectors. The offline sample assumes
cluster DNS pod labels. Adjust for the installed resolver and service address
translation. Pin both the ORBIT hostname list and egress peers. Test changes
against an independent receiver before opening traffic.

When you narrow networkPolicy.worker.egressCidrs, change egressExcept with it.
Kubernetes refuses a policy with an exception outside its CIDR, and the default
exceptions lie inside `0.0.0.0/0` and `::/0` only. Keep the ranges that lie inside
every remaining CIDR of the same IP version, or set `egressExcept: []`. Dropping a
range that does lie inside opens it to workers.

Run `python3 scripts/helm/network.py --context "$CTX" --namespace "$NS" --image "$IMAGE"`
in a disposable namespace using a trusted digest-pinned Python 3 image with
python3 on PATH. The caller needs pod creation, exec, logs and NetworkPolicy
create, update and delete in that namespace. The exercise selects only its
randomly labelled synthetic pods. It checks allowed controls before installing
the rendered policies, tests workers created before and after the policy,
compares each response with receiver logs, changes an endpoint rule and tests
a second port. All policy objects and probes are removed by name and UID.

This is a pod-level test. It does not inspect nodes, create namespaces or verify
browser traffic, external identity providers, public network absence or DNS
forwarding. Those observations need the relevant service operators.
