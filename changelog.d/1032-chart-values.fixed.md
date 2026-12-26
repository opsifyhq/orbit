- Helm chart: the production example lists the external database, NATS and HTTPS targets
  the API must reach through its NetworkPolicy; where the cluster enforces it, the API
  could not connect to its database before. **Upgrade:** with `networkPolicy.enabled` and external services, set
  `networkPolicy.api.extraEgress` to your own addresses.
- Helm chart: a generated launcher token no longer gives each Deployment another Secret
  checksum. Those checksums all changed at the first upgrade, also with the same values,
  and that restarts every pod. A release or
  `fullnameOverride` too long for a Service name is refused before anything is installed.
- `values-offline.example.yaml` and the offline inventory name `launcher-token` as a key
  the platform Secret needs.
