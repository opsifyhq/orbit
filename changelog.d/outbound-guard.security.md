- The [outbound network policy](docs/guide/providers.md#outbound-network-policy) holds
  whatever a private CA bundle contains. A certificate that cannot be read is left out with a
  warning in the log. **Upgrade:** if the log says "failed to build HTTP client with custom
  CAs", your bundle holds such a certificate; remove it.
- Requests with a credential follow a redirect only to the same host and port, or from `http`
  to `https` on that host. **Upgrade:** when a GitLab, a model provider or another server
  redirects to `http` or to another port, set its final address as the base URL. The GitLab
  behind a TLS proxy needs an `https` external URL.
- Four more addresses of cloud metadata and platform services are never reachable through
  a configured URL: `169.254.170.23`, `168.63.129.16`, `fd00:ec2::23` and `fd20:ce::254`.
