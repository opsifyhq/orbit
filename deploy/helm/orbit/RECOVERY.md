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
Block them before the API starts on the restored data. No setting holds
schedules, work sources or output deliveries. They start with the API, which
then claims schedules that became due since the backup, claims issues and
sends pending deliveries. Stopping the workers does not prevent this.

Keep workers stopped until the backup, master key, trust and schema are
verified. Recover into empty storage with compatible binaries. An installed
chart does not leave the database empty: the API creates the schema and the
first rows when it starts. The rehearsal below stops the API, loads the backup
into a new database and then gives that database the name the API uses.

Stop for unknown schema history, invalid certificates, missing keys, stale
permissions or unexplained jobs. Check decryption, approvals, history and
receipts before restoring a single controlled worker.
Do not replay ambiguous effects. Measure recovery time and compare the latest
durable record with the recorded cutoff before reopening intake.

## Synthetic rehearsal

Set `ORBIT_RESTORE_NAMESPACE` to a second preassigned disposable namespace.
Run `python3 scripts/helm/restore.py` with the lifecycle repeat flags for the
source namespace. Both need disposable dynamic storage and permissions
for the fixed release, a TLS fixture Pod, its Service and Secrets. Stage
OpenSSL with x509 -not_before and -not_after support. Keep the fixture
reachable inside the recovery namespace. Use no external integrations.
The drill accepts no existing dump, key, database or release.

1. Keep a witness release running. Complete one mock task in a separate
   source release. Create an encrypted synthetic connection and insert
   database sentinels for an approval, artifact and confirmed receipt.
   Stop the worker and API, check quiescence and catalog an in-memory dump.
2. Remove the source. Install the same name in the recovery namespace.
   Require new claim UIDs and empty history. Reject an invalid archive,
   missing or mismatched key fingerprint and mismatched migration ledger
   in preflight. Restore into a new database with the API stopped.
3. Exercise a deliberate wrong-key control on this synthetic copy alone.
   Require a failed API credential probe. Stop the API, verify the release
   Secret owner and trial key, then restore the original backed-up key.
   A stale CA must still prevent the HTTPS probe. Replace trust and roll
   out. Require the fixture to verify the original credential by digest.
4. Check the original agent, pending approval, artifact digest and single
   receipt. Admit one mock worker and require exactly one fresh result,
   two successful executions total and an unchanged receipt. Check the
   witness and cleanup. Record elapsed database restore through new result
   and any missing records relative to the quiesced cutoff.

The fixture uses synthetic records, an internal HTTPS endpoint and a
mock-only token. It cannot certify network isolation, retained volume
adoption, external delivery deduplication or a site recovery objective.
