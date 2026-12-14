- `POST /api/v1/agent-teams/{id}/runs` refuses an idempotency key that starts with
  `work:` (422). Keys of that form name the run of a piece of work in the ledger.
- Groundwork for work a team does from a responsibility (#739): a team run that
  carries a work contract is shut to API replicas from before this release, every
  step carries the contract and is narrowed to it, and the team's shared
  connections and environment mappings stop at the contract. Nothing starts such
  a run yet: a team's work is still admitted and refused. Migration `0113` adds
  `team_runs.work_advance_claimed_at`. See ADR 0026, "A team's run from a
  contract".
