# 0021 — Measure a delegated task by its outcome, not by its executions

Status: accepted (#670), decided on the maintainer's behalf while they were away.
The dictionary is [Task measures](../architecture/task-measures.md).

## Context

Executions and tokens are easy to count and say little: one task may take
several attempts, a successful execution may deliver nothing, and a merged change
request is not the same as a reviewer's acceptance. The pilot (#650) needs to know
how many changes were accepted, what attention they took and what they cost, on
GitHub and on disconnected GitLab instances alike.

## Decision

1. **The task is the issue**, keyed by the ownership key of #694 and #700:
   organization, code host, instance, repository id and issue. Queue items,
   teams and connections that reach the same issue are one task. An item without
   such a key is its own task and is reported as unstable.
2. **Acceptance is recorded by a person.** A reviewer records `accepted`,
   `declined` or `abandoned` on a queue item; the latest verdict counts. The
   code host's `merged` and `closed` are kept beside it and are used only when no
   verdict exists, as `merged` and `declined`. Merged is never counted as
   accepted.
3. **The code host is not polled for this.** Each delivery verification already
   reads the change request; when the state it reads differs from the last one,
   the new state is stored with its time. A reopened change request is thus seen.
   Reading again is the existing, bounded verification, started by the platform
   or a person.
4. **Prices are the operator's.** ORBIT ships no price and looks none up.
   Versioned price lists with a currency and a basis (metered, estimated,
   subscription) are stored and never changed. A subscription and an unknown
   price are not zero; a ratio over them is marked as a lower bound; with no
   accepted change there is no ratio.
5. **Windows are computed on read.** A task belongs to the window in which it
   first started, and records with a time are read only before the window's end;
   an execution that had not ended counts without outcome or tokens. An attempt's
   delivery result and an agent's model are read as they are now, since ORBIT
   keeps no history of them. No aggregate is stored, so replays and retries cannot
   double count.
6. **A person's interventions come from durable records.** A queue run now
   carries `startedBy` (`person` or `automatic`), because the dispatcher starts
   work as the team's owner and the requester alone cannot tell the two apart. A
   person's cancellations, retries, requeues and issue repairs are read from the
   audit log, where they are already recorded with the item or run; recovery
   resolutions from their own table.
7. **Not observed is `null`.** Active human time and corrective edits are not
   seen by the platform and are reported as `null`. Waiting for a decision is
   reported as waiting, never as work.

## Consequences

- New tables `task_verdicts`, `task_remote_states` and `model_prices` (migration
  `0102`), and an index on the queue item of a team run. The latest state of
  every run verified before the migration is copied in once.
- Interventions depend on the audit log. An organization that prunes it
  (`ORBIT_AUDIT_RETENTION_DAYS`) loses older interventions from the measures.
- The measures depend on verifications having run. A change request merged after
  the last verification shows its older state until it is verified again.
- Runs started before this change carry no `startedBy`; their restarts by a
  person are not counted as interventions, except reruns, which name their
  original.
- Nothing is shown on a screen yet (#671), and the numbers were exercised against
  stand-in records only.
