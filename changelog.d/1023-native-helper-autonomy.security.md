- A helper of a native Agent Team keeps its own autonomy when that is stricter than the
  first agent's (#1023). Helpers ran at the first agent's level and approval mode, so an
  agent at level 1 could write as the helper of an agent at level 4. Every call of a
  helper, with its own tools and with connector tools, is now decided with the stricter
  of the two. The first agent keeps its level, and a helper can no longer start a helper.
  **Upgrade:** upgrade the API and the workers together; an older one of the two keeps the
  old behaviour. In a native team whose helpers are stricter than its first agent, those
  helpers are now refused or wait for an approval where they were not before. To keep the
  old result, raise the helper's own level or give the team a fixed level. See
  [Agent Teams](docs/guide/agent-teams.md#team-autonomy).
