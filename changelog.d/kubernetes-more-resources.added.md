- The Kubernetes connector can read StatefulSets, ConfigMaps, Roles, RoleBindings and
  Secrets. `secrets.list` strips secret data; `secrets.get` returns one explicitly granted
  Secret to the agent, and its payload is redacted from execution events. The connection
  resource allowlist applies to every new capability.
