- A run from a work contract could be claimed, without being narrowed to the
  contract, by an API replica of release 0.41.1 or earlier during a rolling
  upgrade: those releases read no requirement on an execution, and the gate added
  with report runs relied on one. No release contained report runs. The limit is
  now in the database (migration `0111`): only a claim that writes
  `executions.narrowing_claimed_at` takes such a run out of the queue, and an
  earlier release leaves it queued. Until every API replica is upgraded, do not
  create responsibilities: a later call of a run already taken can still be
  answered by an earlier replica, which narrows nothing. See ADR 0026, "What the
  run is given".
