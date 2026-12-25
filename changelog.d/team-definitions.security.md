- The start of a team run refuses the `Idempotency-Key` prefixes that ORBIT uses for its own
  runs: `team:`, `trigger:`, `runtime:` and `rerun:`, and `work:` as before.
  **Upgrade:** a script that starts team runs with a key of that form must use another one.
- An agent team that names a model provider needs the right to use that provider from whoever
  adds it, as an agent does. A provider that the team already names does not stop another
  change.
- A connection that you may not see is reported like one that does not exist when you save an
  agent team.
- A native team that fixes only a level now runs with the strictest approval mode of its
  agents. **Upgrade:** such a team can ask for more approvals than before, and an approval
  override given at the start does not take them away. Set the approval mode on the team to
  choose it.
