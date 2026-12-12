- A continuous runtime can be restarted in place (`POST /api/v1/agents/{id}/runtime/restart`,
  **Restart** on the agent page): the run in progress is cancelled, the count of failed
  runs and the backoff are cleared, the next run starts at once, and a worker that keeps
  a harness instance for the runtime replaces it. Every runtime response now carries
  `phase` (`starting`, `running`, `degraded`, `stopping`, `stopped`) and `phaseReason`,
  which the agent page shows. Failover of a runtime's instance between two workers is
  tested against the real lease (#88). See
  [the domain model](docs/architecture/domain-model.md#agentruntime) and
  [the runtime contract](docs/architecture/runtime-contract.md#failover).
