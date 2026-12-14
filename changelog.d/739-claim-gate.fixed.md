- A run from a work contract could be claimed, without being narrowed to the
  contract, by an API replica of release 0.41.1 or earlier during a rolling
  upgrade: those releases read no requirement on an execution, and the gate added
  with report runs relied on one. No release contained report runs. The limit is
  now in the database (migration `0111`): only a claim that writes
  `executions.narrowing_claimed_at` takes such a run out of the queue, and an
  earlier release leaves it queued. A run this release claimed is also refused
  on every execution route of an earlier replica (migration `0112`): for such a
  run `executions.worker_token_id` holds a value no token has, and the claiming
  token is kept in `contract_worker_token_id`. During a rolling upgrade from
  0.41.1 a report run whose calls reach the earlier replica can fail and use up
  the occurrence's attempts; it is not served without the narrowing. The worker
  now sends a `running` or `complete` report again after a 404. See ADR 0026, "What the
  run is given".
