- A responsibility's report now runs (#739, [ADR 0026](docs/decisions/0026-work-ledger.md)):
  a report on a cadence, done by one agent, whose only evidence is
  `output_delivered.v1`, is queued in the work ledger, started as an ordinary
  execution and completed only when the control plane delivered its output and the
  receiver answered. The run is given only the connections and read capabilities
  its contract names, at an autonomy level that denies writes; this is applied by
  the API for every worker version. It does not limit the harness's own tools on
  the worker. All other work, including a team's and a report that requires
  `artifact_stored.v1`, is still admitted and refused with
  `work_contracts_not_run`. Idempotency keys starting with `work:` are now
  reserved. There is no API yet to cancel or reconcile work.
  An API replica from before this release does not serve these runs: they carry
  a requirement only this release's API credits and wait in the queue during a
  rolling upgrade or after a rollback.
