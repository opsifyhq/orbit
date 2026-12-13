# Work contracts, version 1

Examples and refusals for `orbit_contracts::work_contract` (ADR 0023).
`tests/work_contract.rs` reads every file here: the five examples are accepted
and written back unchanged, and each file under `rejected/` is refused for the
reason its name gives.

All values are invented. Nothing here was captured from a database or a
cluster, and no report, investigation or recovery has run from these records.

A change that breaks one of the examples breaks every stored contract of
version 1: add a new version beside it instead.
