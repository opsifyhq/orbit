- `repo.push` runs in a repository of its own and uses only the connection's address.
  `repo.checkout` and `repo.push` use the token only for the host and port of the
  connection's clone URL. **Upgrade:** when your Git server redirects to another host name
  or port, set the connection's `cloneBaseUrl` to the final address; such a checkout or
  push now fails with "the connection's credential is only for ...". If agents with
  `repo.push` worked on repositories you do not trust, replace the tokens of those
  connections.
