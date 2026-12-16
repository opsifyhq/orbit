- Worker API for intake (#743,
  [ADR 0024](docs/decisions/0024-intake-contract.md#over-the-worker-api)): a worker of a
  source's profile can hold the source and hand over what it read. Nothing reads a source
  yet. Migration `0120` adds two columns to `intake_sources`.
