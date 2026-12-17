# Availability boundaries

Use two or more API replicas with a shared PostgreSQL database and NATS.
Automatic migration uses a PostgreSQL advisory lock. Check migration permissions
and allow startup time for the lock and dependency connections. Stagger upgrades
if the connection budget cannot cover the old and new pools together.
Web replicas use the shared API. Reconnect long streams after termination.
Each fixed worker adds execution slots. Avoid scaling a pool until task effects,
grant lifetimes and recovery from lost acknowledgements have been exercised.
Keep optional MCP at one until its client session behavior is verified.
Bundled PostgreSQL and NATS use singleton Recreate deployments. The optional
launcher is a singleton. External durable, redundant data services and
independent failure domains are prerequisites for high availability.

Enable api.podDisruptionBudget with minAvailable between one and replicas
minus one. A positive budget protects ready API replicas during voluntary
evictions. It cannot police a rolling Deployment update, direct pod deletion
or infrastructure loss. Kubernetes rolling defaults can require a surge pod
for two replicas. Reserve its quota, scheduling space and database connections.
During a stalled rollout inspect readiness, events and pending pods. Restore
capacity or prior compatible settings, then check durable executions before
retrying any work. Never remove the budget or force a drain to clear a stall.

Run scripts/helm/availability.py with lifecycle.py repeat arguments in a
test namespace allowing policy/v1 budgets and create on pods/eviction.
It submits an eviction with a UID precondition for one disposable release
pod. It needs no node access. A 0.42.0 rehearsal reached two healthy API
replicas after 48 s including initial database connection timeouts and a
restart per API. Eviction recovered to two healthy replicas in 4.3 s.
Eight sampled reads through the web proxy succeeded during replacement
and rolling configuration change. Exact synthetic results were verified
before and after. Sampling cannot exclude shorter gaps. Multi-node loss,
approval recovery, stream continuity and mutation replay remain unqualified.
