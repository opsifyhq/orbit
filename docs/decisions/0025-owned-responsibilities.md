# 0025 — Owned responsibilities

Status: accepted (#738). Builds on [ADR 0023](0023-work-contracts.md) (the work
contract an occurrence becomes) and [ADR 0024](0024-intake-contract.md) (the
sources a responsibility may later occur by).

## Context

A saved agent or a schedule does not say who answers for an ongoing duty, what
it covers, or what it may do. A schedule trigger starts a run with everything
its agent may do, under no person's name, and an edit changes what the next run
does without a record of what the last one was asked.

## Decision

1. **A responsibility is a named record with an owner.** One specification
   (`orbit_contracts::responsibility::ResponsibilitySpec`, contract version 1)
   holds the tenant, the owner (a user), the agent or agent team that acts, the
   subjects in scope, a goal, the evidence that shows it met, the actions
   permitted at most, the connections it may use, when it occurs (a cadence or a
   source), budgets, escalation and retention. Unknown fields are refused.
2. **It names things by id only.** No credential, address or token is in a
   specification. Secrets stay in connections.
3. **Versions are never changed.** An edit writes the next version and names the
   version it was made from; when that is no longer current the edit is refused
   with 409 and nothing is written. The database refuses an update of a stored
   version, and a version number that goes down.
4. **An occurrence freezes its version.** The scheduler's claim reads the current
   version under a lock an edit waits for, and writes it into the occurrence in
   the transaction that advances the schedule. An occurrence names the version
   before an edit or the one after it, and keeps it.
5. **Three states: active, paused, retired.** Retired is final; the database
   refuses to leave it. The name of a retired responsibility is free again.
6. **The cadence belongs to the responsibility, not to a trigger.** The cron
   expression, the next time it is due and its occurrences are columns and a
   table of the responsibility itself, read by the same scheduler tick with the
   same calendar rules as schedule triggers. Nothing of a responsibility is a row
   in `triggers`: to every release before this one such a row is an ordinary
   schedule, and an older replica still running beside a newer one during an
   upgrade would start it as an ordinary run with everything its agent may do.
   The database refuses a next time on a responsibility that is not active, so no
   statement restarts a paused or retired duty.
7. **What the owner may do is read when it matters, never copied.** The same
   check runs when a version is written, when a paused responsibility is resumed
   and for every occurrence: the owner exists, is active and holds
   `triggers:write`; the owner may use the agent or team and it is active; the
   owner may use every connection.
8. **One kind of occurrence is run; the rest are recorded.** A responsibility's
   work is a work contract. An occurrence that passes every check is admitted to
   the work ledger (ADR 0026). A report by one agent or by a team whose only
   evidence is a delivered output is queued and run, held to the contract's actions by the
   control plane; the occurrence ends as `started` with `work_admitted`, and
   `runsWork: true` says so in the API. Every other responsibility ends its
   occurrences as `skipped` with `work_contracts_not_run` and shows
   `runsWork: false`: starting an ordinary run of the agent instead would give it
   everything the agent may do, which is more than the responsibility permits.

## What each event does

The second column is what the code does to an occurrence that waits. The third is
what the decision requires for one that runs. For the one kind of work that runs (a
delivered report, ADR 0026) the third column is implemented for pause, retire, an
owner disabled or removed, a revoked permission or connection, and an agent that is
not active: see "What stops work that runs" there. Reconciling an action already
sent applies to work with external writes, which is not run yet.

| Event | Waiting occurrence (implemented) | Running occurrence |
|---|---|---|
| Pause | Ended as `skipped`/`responsibility_paused`. The schedule stops. One the dispatcher holds at that moment is ended by the dispatcher with the same reason. | Finishes under its frozen version. Nothing new starts. |
| Resume | The owner's permissions are checked first; a failed check refuses the resume. The next time is computed from now. Times that passed while paused are not made up. | — |
| Retire | Ended as `skipped`/`responsibility_retired`. The schedule stops for good. Versions and occurrences stay. | Cancelled; an action already sent is reconciled before the occurrence closes. |
| Connection unshared or deleted | Deleting a connection a non-retired responsibility names is refused (409, names the responsibility). Unsharing is allowed; the occurrence ends as `connection_revoked`. | Checked again before every use of the connection; the use is refused. |
| Owner disabled or removed | `owner_lost`. | Stops at the next use of anything. |
| Owner's role no longer allows scheduling; owner may no longer use the agent or team | `permission_revoked`. | As above. |
| Agent not active | `actor_inactive`. A permanent delete of the agent or team is refused while a non-retired responsibility names it. | As above. |
| Edit, same cadence | Keeps its version. A time that is due and not yet claimed is kept and occurs with the new version. | Keeps its version. |
| Edit, other cadence | Keeps its version. The next time is computed from now with the new cadence. | Keeps its version. |
| Edit to "by a source" | No next time. | Keeps its version. |
| Times missed while the scheduler was away | The oldest is handed to the dispatcher. Up to 100 later ones are recorded as `skipped`/`missed_tick` and none is run late. | — |
| Daylight saving | A local time that does not exist occurs at the next time that does; a local time that happens twice occurs at the first. One occurrence a day either way. | — |
| Storage fails during the check | The occurrence waits and is checked again. | — |

An occurrence the dispatcher ends writes a `responsibility.occurrence_skipped`
audit row with the reason and the version. Occurrences ended by a pause or a
retirement are counted in that action's `responsibility.paused` or
`responsibility.retired` row; missed times are in the occurrence history only.
Creating, versioning, pausing, resuming and retiring write `responsibility.*`
rows.

## Upgrade

Migration 0105 adds tables only. A replica of an earlier release that is still
running during the upgrade does not read them and starts nothing for a
responsibility; occurrences wait for a replica of this release. An earlier
release does not start against a database that has 0105 (it refuses a migration
it does not know), so going back needs the database restored.

## What is stored and what is enforced

| Field | State |
|---|---|
| Owner, actor, connections | Enforced when written, on resume and for every occurrence |
| Cadence | Enforced: it is the schedule |
| Subjects, goal, evidence, actions | Validated as a work contract when written. Enforced for the one kind that runs, a delivered report (ADR 0026); otherwise nothing runs |
| Budgets, escalation, retention | Validated and stored. Attempts for each occurrence and minutes for each attempt are applied to work that runs. Admission counts started occurrences across versions by scheduled date in the frozen cadence timezone (UTC by default). One occurrence consumes one slot across all scopes and retries. Missed and refused ticks consume none. Concurrent dispatchers serialize the check per responsibility. Excess ticks are skipped with `daily_budget_exhausted`. Notifications and history removal remain unimplemented. Escalation targets must exist when a version is written |
| Occurs by a source | Enforced for the health investigation of one Deployment, whose source is the worker's Deployment observer. Any other is validated and stored, and cannot occur |

## API

`/api/v1/responsibilities`: list, create; `/{id}`: read with the current
version; `/{id}/versions` and `/{id}/versions/{n}`: history and one version;
`POST /{id}/versions` with `expectedVersion`; `POST /{id}/pause`, `/resume`,
`/retire`; `/{id}/occurrences`. Writes need `triggers:write`, reads
`agents:read`. Only the owner, or an owner or admin of the organization,
changes a responsibility, and only an owner or admin names somebody else as
owner. An edit that leaves `owner` out keeps the current owner. With team isolation on, others do not see it.

## Not decided here

- Escalation delivery and history removal.
- Transferring a responsibility whose owner is gone. Today an owner or admin
  writes a new version that names another owner.
- A responsibility owned by a team.
- A screen in the web app.

## Evidence

Controlled tests with PostgreSQL 17 on macOS arm64; no real harness and no live
system.

- `cargo test -p orbit-contracts --test responsibility_contract`: 3 accepted and
  23 refused specifications.
- `ORBIT_TEST_DATABASE_URL=… cargo test -p orbit-store --test responsibilities`:
  eight edits of one version at once (one wins); an edit and a claim at once, in
  both orders; missed times; both daylight-saving days of 2026 in
  Europe/Amsterdam; a process that stops holding an occurrence; direct SQL that
  tries to make a paused and a retired responsibility due.
- `ORBIT_TEST_DATABASE_URL=… cargo test -p orbit-api --test api_integration responsibilities::`:
  the API, and one occurrence for each thing an owner can lose.

An earlier design kept the cadence in a schedule trigger. Its edit-and-claim test
deadlocked (two rows locked in opposite orders), and review found the upgrade
hazard of decision 6. Both went with the trigger: a change and a claim now lock
one row.
