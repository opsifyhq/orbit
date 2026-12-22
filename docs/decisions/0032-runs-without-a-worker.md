# 0032 — A run without a worker does not use the agent's limit

Status: accepted (#950).

## Context

`resources.maxConcurrentExecutions` (1 by default) counted every unfinished run of an agent,
queued ones included. A run for a harness that no worker serves waits in the queue. It uses
nothing, yet it kept its agent from starting anything else until someone found and cancelled
it.

## Decision

Decided by the product owner on 2026-12-22.

- A queued run counts only when an online worker can take it: one that reported in the last
  60 seconds with a valid token, serves the harness and the placement, has the connectors and
  tools the run needs, and whose worker setup covers the agent. The rule is
  `AgentLoad::may_start` in `orbit-domain`.
- At most 10 runs of an agent may wait without a worker. The next start is refused with a
  message that says so.
- A schedule skips its tick while its own previous run is still queued.
- The limit is also kept where a run leaves the queue. Without that, ten waiting runs would
  all start when a worker comes online. Claims for one agent take turns on a database lock,
  so this holds with many workers and API replicas.
- Team steps and the ticks of a 24/7 runtime keep having no concurrency limit.

A run that lacks only a worker's guarantees
([ADR 0020](0020-shared-delivery-contracts.md)) still counts: the claim
decides on those with information the count does not have.

## Consequences

- With a worker online nothing changes: a start over the limit is refused, not queued.
- While a launched worker is still starting, it is not online yet, so runs may wait for it.
- Runs that waited start one after another, oldest first.
- During a rolling upgrade, an API replica from before this change can still hand out more
  than the limit.
