- Storage for the intake contract (#743, [ADR 0024](docs/decisions/0024-intake-contract.md)):
  what a source reports is admitted once, under a fenced lease and in one transaction
  with its checkpoint. Nothing reads a source yet and nothing is started from it.
  Migration `0119` adds tables only.
