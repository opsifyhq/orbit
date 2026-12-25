- The documentation of helper connectors in a native team (`nativeSubagentConnections`), and
  Team Studio when you turn them on, now say what was verified: OpenCode 2.4.3 loads the
  rules that keep each helper to its own connections, but this was not tested with the 2.3.0
  in the worker images. **Upgrade:** until it is, do not bind a connection in such a team
  that one of its agents must not use.
