# Placement in a preassigned namespace

The global nodeSelector, affinity, tolerations and topologySpreadConstraints
apply to API, web, MCP, PostgreSQL, NATS, fixed workers and all their init and
tool containers. One PodSpec covers all containers in a pod. No component
overrides are merged. Helm merges maps and replaces lists across values files.
Use an explicit spread labelSelector matching the release and component labels
you intend to count. These fields do not change Deployment selectors.

**Upgrade impact.** Previous releases skipped placement on bundled storage.
Check volume topology compatibility before changing a selector. A launcher
cannot pass these constraints to generated Jobs. Rendering now refuses any
nonempty placement setting with the launcher enabled. Migrate to fixed workers
using values-namespace.yaml before enabling placement. Do not remove mandatory
constraints to bypass this check. Existing launches require independent review.

Ask the platform owner for the allowed labels, taints and storage classes.
Use required node affinity or a selector for mandatory placement. A toleration
only permits scheduling. A preferred affinity or ScheduleAnyway allows fallback.
A node architecture label does not prove that the selected images will run.
Existing pods can remain bound after labels change. Recheck after replacement.

Inspect pod conditions and namespace events for Unschedulable, unbound claims,
volume node affinity conflicts and untolerated taints. Restore compatible values
and wait for Ready pods. Keep existing claims and verify application state.
An incompatible bound volume requires a separate data migration. Do not delete
a claim to clear Pending.

Run scripts/helm/placement.py with the lifecycle.py repeat arguments in a
test namespace with disposable storage. The drill checks an impossible selector,
a Linux selector, a toleration upgrade, claim identity and exact worker output.
It does not read Nodes, change taints, or establish multi-pool isolation.
