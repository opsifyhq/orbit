- Intake sources can be paused, resumed and given another configuration without losing
  their place, each with a reason in the audit log (#743,
  [ADR 0024](docs/decisions/0024-intake-contract.md#what-an-operator-changes)). Nothing
  reaches this from the API or the web app yet. Migration `0125` adds columns to
  `intake_sources`.
