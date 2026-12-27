- The MCP server marks `executions_start` and `team_runs_start` as not safe to repeat. When
  the answer to a start is unclear, the error names the `idempotencyKey` to retry with.
- A license file that cannot be read is reported as an error, not shown as no license.
  `orbit-license-cli sign` refuses dates that ORBIT cannot read.
- `ORBIT_OIDC_EMAIL_CLAIM=sub` works. A failed request to a host with `dns` or `tls` in its
  name is no longer reported as a DNS or TLS problem.
- A Kubernetes connection that was stored with a blank kubeconfig context or CA certificate
  works: ORBIT reads both as not set.
