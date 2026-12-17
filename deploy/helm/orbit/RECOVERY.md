# Removing and restoring a release

**Treat uninstall of bundled storage as destructive.** The chart renders PVCs
without a keep annotation. Removing the release requests deletion of those
claims. The platform controls backing volume reclamation. Never infer either
recoverability or secure erasure from a missing claim.

| Owner | Objects and action |
| --- | --- |
| Namespace release | Deployments, Services, configured ServiceAccounts, policies, optional discovery and ingress, bundled PVCs and chart-created Secret are removed on normal uninstall |
| Helm operator | release history can contain credentials. Restrict its readers and handle retained history separately. Verify hook cleanup on interruption |
| Platform owner | pre-existing admission controls, storage classes, volumes, registry trust and ingress controller remain outside namespace operations |
| External owners | pre-created Secrets, accounts, databases, bus, certificates, artifacts, backups and remote effects require separate retention decisions |
| Runtime | reconcile active work, Jobs, workspace volumes and per-launch credentials before removal. A Job can outlive a release |

Use the fixed-worker namespace profile. It creates no launcher RBAC or
cluster admission resources. Stop if older revisions own shared controls or
if the release ownership inventory is ambiguous. Do not adopt another
release's objects, remove a namespace or change platform policy.

## Before removal

1. Confirm context, namespace, release revision and resource UIDs. Inventory
   schedules, approvals, queued and active work, remote receipts and leases.
   Pause intake, settle or hold effects, revoke launch credentials and stop
   writers before taking the recovery point.
2. Take a consistent database backup and independently protect the exact
   master key, external Secrets, configuration, artifact store, required bus
   state, trust and image digests. Authenticate the backup inventory, verify
   the archive and rehearse a restore. Keep material outside Helm values,
   issue evidence and logs.
3. Proceed only with authorized release removal. Compare the remaining
   inventory with the ownership table and check sibling releases. Never
   automate purge from a label or name match. Purge needs its own explicit
   scope, verified owner and retention decision.

## Restore gate

Use a preassigned isolated recovery namespace with outbound effects blocked.
Keep workers, integrations, schedulers and write paths disabled until the
backup, master key, trust and schema are verified. Recover into empty storage
with compatible binaries. Stop for unknown schema history, invalid certificates,
missing keys, stale permissions or unexplained jobs. Check decryption,
approvals, history and receipts before restoring a single controlled worker.
Do not replay ambiguous effects. Measure recovery time and compare the latest
durable record with the recorded cutoff before reopening intake.

## Synthetic rehearsal

Run scripts/helm/restore.py with lifecycle.py repeat arguments in a test
namespace supporting two releases and disposable dynamic storage. It accepts
no existing dump or release name. Only a mock task and a newly created
database are used. The dump stays in memory. An independent release remains
running while a second release is removed and installed under its old name.
The drill requires new claim UIDs, empty history, an intact backup, matching
migration versions and the original key fingerprint. It restores into a
separate database before switching the disposable API and verifying exact
output. Its negative checks are harness safeguards, not product admission
controls. It does not validate production isolation, trust renewal, retained
volume adoption, external effects or a site recovery objective.
