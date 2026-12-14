# 0026 — One ledger for work

Status: proposed (#739). Builds on [ADR 0023](0023-work-contracts.md) (what a
piece of work is asked to do), [ADR 0022](0022-observation-without-idle-model-calls.md)
(one open piece of work for a resource) and [ADR 0025](0025-owned-responsibilities.md)
(the occurrences that are the first source).

## Context

Work reaches ORBIT four ways: a person asks, a schedule or a responsibility comes
due, a queue item is ready, a source reports an occurrence. Each has its own
record and its own rule for "already seen": an idempotency key on executions, a
fire key on triggers, a status column on queue items, a unique index on observed
work. None of them says who owns the work now, and a queue item's claim is a
status and a timestamp: a holder that comes back late cannot be told from the
current one.

## Decision

1. **Work is one record, whatever started it** (`work_items`). It is not an
   attempt: a piece of work has zero or more attempts (`work_attempts`), and an
   attempt points at the execution or team run it started. The work outlives them.
2. **The key is the tenant, the source, the resource and the occurrence**
   (`orbit_contracts::work::WorkKey`), derived from the `SourceRef` and
   `SubjectRef` of ADR 0023 and from nothing else. The goal, the actor and the
   version of a responsibility are not in it, so an edit does not make an
   occurrence new work. A time is keyed as an instant, however its zone was
   written. A manual request gives its own key; without one it is refused.
3. **A responsibility's cadence is a source of its own.** `SourceRef` gains
   `cadence` (a responsibility and the time it came due). A responsibility has no
   trigger, and the placeholder that named a nil trigger is gone. A contract from
   a cadence must be held to the same responsibility. The variant was added before
   any contract was stored, so contract version 1 did not change for stored data.
4. **Admission is idempotent for all time, and answers one of three things.**
   `Stored`: new work. `Duplicate`: this occurrence was admitted before, also if
   its work has settled since. `AlreadyOpen`: the source reports on a resource and
   another occurrence already has open work for it; nothing is opened. Both rules
   are unique indexes, so two replicas that admit at once get one row.
5. **Six states, and one function that says which follows which**
   (`orbit_contracts::work::step`): `queued`, `blocked`, `active`, `waiting`,
   `settled` (with an outcome: `completed`, `failed`, `cancelled`, `refused`) and
   `uncertain`. Every transition is a row in `work_transitions`, written in the
   transaction that makes it; the database refuses to change one.
6. **Uncertain is left only by reconciling.** An attempt that ends without
   anybody knowing what it changed outside, or whose holder's lease ran out after
   it had started something, leaves the work uncertain. No attempt starts, a
   cancel is recorded and does not settle it, and it is settled or queued again
   only by a finding: the effect is there, or its absence was verified.
7. **Cancelling active work does not take it from its holder.** The request is
   recorded; the work settles when its attempt ends: completed if it succeeded all
   the same, cancelled if it stopped or failed, uncertain if nobody knows.
   **Cancelling work nobody holds** settles it at once, unless it was last put
   down by an attempt that had already started something: then it becomes
   uncertain and keeps its claim on the resource until somebody verifies what was
   changed. An attempt that is stopped without a cancel, as when a worker drains,
   returns the work to the queue.
8. **Ownership is fenced.** A claim, a handoff and a lost lease each move the
   work's generation. Every write of a holder carries the generation it was given
   and is refused when the work has moved on; the database refuses a generation
   that goes down, and a holder on work that is not active.
9. **Queued work can always be claimed.** Putting work down until a time or an
   answer costs no attempt, cancelled work that is put down settles as cancelled,
   and a retry is offered only while an attempt is left: no sequence of events
   leaves work in the queue that nobody can take (tested over every sequence).
   Reopening work is refused while other work for the same resource is open.
   **A lease lost before the attempt started anything** returns the work to the
   queue and gives the attempt back. Whether it had started is a fact the holder
   writes (`work_attempts.started_at`) before it starts anything.
10. **PostgreSQL is the replay.** Expired leases and waits that came due are
    found by a pass over the tables (`recover_work`); no event is needed.
11. **Work that will not be attempted is admitted and closed in one step**, as
    `settled` / `refused` with its reason, so that a replay is a duplicate and not
    a second refusal.

## What this build does

- An occurrence of a responsibility that passes every check is admitted as work,
  one piece for each resource in scope, in the transaction that ends the
  occurrence, and closed as `refused` with `work_contracts_not_run`. An occurrence
  that a check stopped is not work.
- `GET /api/v1/responsibilities/{id}/work` and `…/work/{workId}` show the work,
  its attempts and its transitions, to whoever may see the responsibility.
- Migration 0106 adds three tables and changes no existing one.

## What it does not do

- **Nothing claims work outside tests.** Claim, lease, handoff, retry, cancel and
  reconcile are in the store and tested against PostgreSQL; no dispatcher or
  worker calls them yet, and there is no API to cancel or reconcile. Work
  contracts are still not run (ADR 0023).
- **Existing paths are not routed through it.** Manual runs, schedule triggers and
  GitHub and GitLab queue items keep their own records and rules. Their history
  is untouched, and has not been compared before and after an upgrade because
  nothing about them changed.
- **No API admits a one-off task.** The key and the store accept a manual request;
  the endpoint comes with the change that can run it.
- **No recovery pass is scheduled.** `recover_work` runs in tests only, because
  nothing holds a lease yet.

## Consequences

- An older replica during a rolling upgrade does not know the new tables and does
  not write them; it ends an occurrence as skipped without work. The occurrence is
  still recorded. Rolling back past migration 0106 needs a database restore.
- The next change that runs work has one place to claim it from, and has to
  write `started_at` before its first outside effect for rules 6, 7 and 9 to hold.
- The holder's calls (renew, end, put down, hand off) are addressed by work id and
  generation and take no organization. Whoever exposes them to workers has to
  check the worker's organization first.
