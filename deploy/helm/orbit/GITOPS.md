# Render and reconcile into an existing namespace

Pin the chart archive checksum, Helm build, Kubernetes capabilities, release
name and namespace together. Pin all enabled application images by digest and
stage them before sync. The example is a reference overlay, not a site
configuration. Provide the public origin, internal endpoints, CA and egress
rules separately. Apply values-prod.example.yaml, then values-gitops.yaml,
then protected site references and finally values-namespace.yaml. Do not
store credentials or rendered Secret resources in a repository.

1. Confirm namespace permissions, available APIs, storage, ingress and network
   enforcement with the platform owner. Never install a CRD as part of this sync.
2. Provision the named application, database, event, registry, metrics, licence
   and TLS Secrets separately. Check keys and ownership. Preserve the master
   key across syncs, backups and reinstalls. Supply worker credentials before
   enabling fixed workers.
3. Render with helm template and explicit capabilities. Compare object identities,
   selectors, image digests and PodSpecs. Reject unexpected resources before
   applying. Run migrations once under the supported locking procedure, then
   check readiness and an authenticated read before enabling workers.
4. Trigger an explicit rollout for changed external Secret contents. A stable,
   non-secret revision annotation can do this. An unchanged reference cannot
   detect rotation. Avoid timestamps and generated markers on no-op syncs.
5. Keep test hooks out of normal desired state. Prune only previously managed
   identities after quiescing work. The example owns Deployments, Services,
   networking and service accounts. External Secrets and durable stores are
   outside its inventory. Review optional ingress removal separately.

The optional chart-managed launcher token uses lookup or randomness. Disable
that path for rendering. Connected Helm upgrade checks can consult the active
master key. Offline rendering cannot establish that the referenced key is
correct. Pin it independently and verify before reconciliation.

Run the gitops.test.mjs suite for clean-process comparisons, upgrade rendering,
drift detection and removal. Run scripts/helm/reconcile.py with lifecycle.py
repeat arguments for a kubectl server-side apply simulation using temporary
development dependencies. It compares pod UIDs, changes scale, injects drift
under the same manager, repairs and prunes the client, then checks the
separately owned Secret and source record. This does not qualify a specific
controller, field ownership conflict resolution or production identity.
