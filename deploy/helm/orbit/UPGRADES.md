# Upgrades in an existing namespace

Before making changes, record the installed release revision, verified chart
and image digests, Kubernetes and Helm versions, migration ledger, claim UIDs,
pending approvals, in-flight work and effect receipts privately. Quiesce writes
and record the recovery point. Verify a separate backup of PostgreSQL, the
master key, other external Secrets, trust, configuration and artifact data.
Check that the restore works in isolation before accepting an irreversible change.

| Situation | Decision |
| --- | --- |
| Old release manages admission resources | stop and coordinate ownership transfer separately. A namespace token cannot remove old cluster objects |
| Same images and schema, only reversible chart resources changed | compare both renders, verify configuration references and exercise rollback on a disposable copy |
| New migration, image skew or unclear data compatibility | withhold work. Use a forward repair or a verified restore of the whole compatible set |
| Failed or interrupted migration | inspect the ledger and actual schema before restarting. Never edit migration history to bypass a failure |
| Missing original key or unverified backup | keep execution disabled and recover the protected material first |

Prefer reset-values with reviewed explicit overrides, applying values-namespace.yaml
last. Blind reuse can retain removed keys or omit new safety defaults. Review
old values privately, render both revisions and reject changes to selectors,
ownership, credentials and pull references. Keep old workers quiescent until
the version pair is proven. Verify database readiness, bus status, API replicas
and authorization before admitting one controlled task. Compare its independent
result and receipts. A Helm rollback does not revert SQL, Secrets or remote effects.

## Rehearsal

This drill is written for 0.42.0 to 0.43.0 and refuses a newer target. Another pair of
versions first needs its versions, checksums and number of migrations in
scripts/helm/upgrade.py.

Use the published orbit-0.42.0.tgz as PREVIOUS_CHART. The SHA-256 verified by
scripts/helm/upgrade.py is
`74549a77abf6ea441650517ffa77d748914e8a475326290562e628fb94e45933`.
Run it with lifecycle.py repeat arguments and a separately packaged target.
Record its emitted checksum. The default UPGRADE_MODE=chart explicitly pins
API, web and worker to 0.42.0 even for a 0.43.0 chart. This isolates chart
behavior. Keep the matching images available. For UPGRADE_MODE=forward,
stage both versions and use the published orbit-0.43.0.tgz with SHA-256
`cf55a2718274f97c1a2b05e4a53921109bde335907bd1b9a29b095f95957978d`.
The test removes the old worker and deliberately stalls the candidate API
with an absent image and pull policy Never. Require ErrImageNeverPull,
unchanged inventory and no worker before repairing forward. Record elapsed
time through recovery. Require two ready candidate API replicas and five
new successful migrations through 121. With intake held and only a mock
credential available, check a fresh heartbeat from a 0.42.0 worker and then
a 0.43.0 replacement. Require exactly one worker and unchanged records
at each step. Only the matching version receives new work. This bounds
the skew experiment to registration and replacement.

Forward mode uses OpenSSL and an independent temporary HTTPS receiver.
Check one delivery ID before the upgrade and again after replacing the
worker. Submit a second task and repeat its request with the same idempotency
key. Require the same execution ID and exactly two single-attempt delivery
records matching the receiver. No rollback or SQL probe runs in forward mode.

In chart-only mode, the drill creates a new release,
disables the old chart's launcher and policy explicitly, seeds a user, an agent
and a completed synthetic execution, compares claims and inventory, checks
credential reuse, rolls back to its own revision two and upgrades again.
Both modes insert a pending approval, artifact contents and one confirmed
write receipt directly into the synthetic database. Verify their identities,
bytes, digest and counts independently. This tests storage preservation.
The approval and write receipt are synthetic. Forward mode independently
exercises real webhook delivery inside the namespace.
The drill refuses rollback if running image IDs change. The separate SQL probe
runs the checkout migrations after 116, including 121, inside transactions on
that disposable database. It cannot establish SQLx application startup,
mixed-version interoperability, or migration reversal on a deployed database.
