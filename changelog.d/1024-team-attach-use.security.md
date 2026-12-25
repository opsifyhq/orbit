- Attaching a connection or a set of worker variables to an Agent Team takes use access to
  it (#1024). View access was enough, so somebody who could only see a connection, for
  example a viewer of the access team that owns it, could attach it to a team that
  somebody with more access then ran. The connection of a work source and model providers
  already asked for use. What a team already has stays. **Upgrade:** check the connections
  of teams that people with less access have edited. See
  [Agent Teams](docs/guide/agent-teams.md#team-connections-and-worker-variable-sets).
