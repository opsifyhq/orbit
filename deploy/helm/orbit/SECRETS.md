# Namespace credential lifecycle

For production use values-prod.example.yaml with a protected site override,
then apply values-namespace.yaml last. Use operator-managed PostgreSQL, OIDC
and NATS. Keep credentials out of values, shell arguments and diffs. The
following fragment contains references only. Supply the actual Secret objects
through your namespace's approved process.

```yaml
secrets:
  create: false
  existingSecret: orbit-platform
  masterKey: ""
postgresql:
  enabled: false
externalDatabase:
  enabled: true
  existingSecret: database-connection
  urlKey: uri
nats:
  enabled: false
externalNats:
  enabled: true
  url: ""
  existingSecret: event-connection
  urlKey: url
license:
  existingSecret: orbit-license
monitoring:
  token:
    existingSecret: metrics-auth
imagePullSecrets:
  - name: private-images
```

All names refer to the release namespace. Use a protected operator identity
to manage Secrets. Never grant the worker ServiceAccount read access to them.
A user with permission to deploy arbitrary pods in the namespace can potentially
consume any Secret in it. Separate trust boundaries by namespace.

| Owner and input | Read by | Change procedure |
|---|---|---|
| Platform operator, master-key | API | Keep stable with the database. Back up separately and restore the same key before starting the API |
| Database operator, externalDatabase Secret | API | Full URL via urlKey, otherwise host, port, dbname, user and password. Roll API after rotation. Overrides the platform database-url |
| Platform operator, database-url | API without a separate database Secret | Roll API. Bundled postgresql.password is an inline initialization value and is not changed by rolling the API |
| Event operator, externalNats Secret | API | Whole URL under urlKey. Roll API and verify events plus persisted work |
| Identity operator, oidc-client-secret or development dev-token | API | Client secret optional for public clients. Roll API, test new authentication, revoke old and retest |
| Licence operator, license.key (license.jwt by default) | API file mount | Roll API and check entitlement |
| Metrics owner, monitoring.token.key | API and configured scraper | Coordinate API and scraper change. Scraper must use the same namespace for token references |
| Registry owner, docker config pull Secret | Kubelet | Replace credentials, test a new pull with an uncached image. Running processes do not need registry access |
| Platform operator, worker-token, opencode-worker-token, pi-worker-token | Corresponding fixed worker | Issue scoped replacement, drain, roll the worker and confirm a fresh result before revoking the old token |
| Harness operator, OpenCode auth export and Pi seed | Corresponding init container | Restrict to required files and recreate pods. Seed copies do not track later updates |
| Platform operator, launcher-token (required while launcher.enabled, the default) | API and launcher only | Pause launches and roll both. Generated workers use independent per-launch credentials |
| Private trust owner, caCertificates.key | Configured client pods | Stage overlapping trust, restart affected pods, verify private endpoints before removing old roots |

An existing platform Secret requires secrets.create=false. Helm does not own it.
When its name changes the pod reference changes. Replacing data in place does
not update environment variables, subPath files or copied seed material. Roll
each reader explicitly. Pending pods may resolve new values when they start.
Running Jobs retain their original environment. Drain or cancel when authorized,
then submit new work after revocation. Do not rely on propagation timing.
Current Jobs are outside the fixed-worker installation profile.

Chart-created development Secrets, bundled initialization passwords and inline
license values can be recovered from Helm history or rendered manifests. Restrict
access even after migration. A Vault address alone does not provision Secrets.
No proprietary synchronization controller is required.

## Protect the encryption key

Set secrets.masterKeySha256 to the lowercase SHA-256 of the exact high-entropy
base64 text stored in master-key, with no trailing newline. Store this fingerprint
independently from the Secret. Connected Helm upgrades compare the previous
and proposed keys and refuse a missing or changed key and removal of a recorded
pin. A pin also detects same-name replacements when the original Secret contents
are already gone. Without a pin, an overwritten Secret cannot reveal its old value.
Offline rendering cannot perform live lookups. Verify the pin independently
before applying rendered manifests, reinstalling or restarting readers. Helm
cannot protect an already running namespace against direct Secret mutation.

There is no supported in-place master key migration. See ADR 0004 and the
Restore section of docs/development/backup-and-upgrade.md. If the key is
lost stop changes, restore the matching database and key into an isolated recovery
namespace, and verify decryption before cutover. Never generate a replacement
as an upgrade workaround.

Use scripts/helm/rotation.py with the repeat lifecycle arguments in a disposable
namespace. It exercises development authentication with synthetic data, checks
the active and revoked identities, and confirms external ownership across reinstall.
It does not qualify production OIDC, registry refresh or active Job revocation.
