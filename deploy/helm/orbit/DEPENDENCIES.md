# PostgreSQL and events

Use independent credentials for disposable installations. In production provision
services, backups and private trust before the chart. Every reference below is in
the release namespace. Use the namespace overlay for fixed workers.

| Selection | Configuration | Owner |
|---|---|---|
| Bundled PostgreSQL | postgresql.enabled, fresh password, user and database | Helm creates one deployment, service and PVC |
| External PostgreSQL URL | Disable bundled PostgreSQL. Enable externalDatabase and select existingSecret plus urlKey | Database operator supplies a full URI with the intended port and sslmode |
| External split fields | Same selection with urlKey empty | Operator supplies host, port, dbname, user and password. Remap via the corresponding Key settings |
| Platform Secret | secrets.create=false with secrets.existingSecret and no separate database Secret | Operator supplies database-url |
| Bundled NATS | nats.enabled | Helm owns a single JetStream server, service and PVC |
| External NATS | Disable bundled NATS. Enable externalNats. Reference existingSecret and urlKey (default url) | Operator supplies a connection URL to a JetStream-enabled server |
| No NATS | Both NATS switches off | One development API replica only. Memory notifications disappear on restart |

The split form encodes user, password and database separately. Supply a valid
numeric port and avoid leading or trailing whitespace. Use a pre-encoded full
URL for other options. Use verify-full with a matching DNS name and trusted CA
for PostgreSQL identity checks. The split default require requests transport
encryption and should not be treated as hostname verification. A plaintext
test server needs explicit disable. Do not copy that setting into production.

Inline externalDatabase.url and secrets.databaseUrl are only for chart-created
Secrets. Helm stores inline values and release history. Inline externalNats.url
must be credential free. Use a Secret for authenticated endpoints. TLS, client
certificates and authentication require separate live checks with the actual
client and server. This chart does not provision NATS accounts or configure
client certificate files. Limit the unauthenticated bundled server to isolated
development networks. PostgreSQL holds execution state even if notifications
stop. Check task output after recovery, not just readiness.

## Recovery

- Give the migration identity schema ownership and the rights required by pending
  migrations. With a separate migrator, finish migrations before starting the API
  with api.autoMigrate=false. Check successful rows in _sqlx_migrations.
- For pending PVCs inspect namespaced events, quota and storageClassName. Ask
  the storage owner to confirm provisioning and expansion. Never change the
  class on a bound PVC. Expand only with a tested backup and driver support.
- For missing keys inspect Secret key names privately without printing data.
  Check service endpoints, authorization and certificate names. Correct references
  and roll the API. A changed initialization password does not change an existing
  PostgreSQL role. Coordinate that change in PostgreSQL first.
- Restore connectivity before restarting clients. Confirm the original record,
  expected execution count and a fresh deterministic result. If the event bus
  is unavailable, inspect persisted execution state before attempting a retry.
- Helm owns bundled PVCs. Switching either dependency to external or uninstalling
  can delete data. Migrate to a separately verified destination and verify a
  restore first. External services and Secrets must be backed up by their owners.

Run `python3 scripts/helm/dependencies.py` with the same arguments as the repeat
case in scripts/helm/README.md. Use a disposable namespace with scale and rollout
rights. The test only targets its random releases, synthetic records and temporary
connection Secret. It interrupts individual components and restarts the API after
each dependency comes back. External here means a second release consuming the
first release's services. It does not establish automatic failover, live TLS or
managed database compatibility.
