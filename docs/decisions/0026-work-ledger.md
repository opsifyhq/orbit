# 0026 — One ledger for work

Status: accepted (#739). Builds on [ADR 0023](0023-work-contracts.md) (what a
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
    found by passes over the tables (`recover_lost_work`, `queue_due_work`); no event is
    needed.
11. **Work that will not be attempted is admitted and closed in one step**, as
    `settled` / `refused` with its reason, so that a replay is a duplicate and not
    a second refusal.

## What this build does

- An occurrence of a responsibility that passes every check is admitted as work,
  one piece for each resource in scope, in the transaction that ends the
  occurrence. An occurrence that a check stopped is not work.
- **One kind of work is run: a report on a responsibility's cadence, done by one
  agent or a team, whose evidence is `output_delivered.v1`.** One agent's report that
  requires its stored artifact (`artifact_stored.v1`, alone or with the delivery) is
  run when the installation has turned that on ([ADR 0029](0029-typed-artifacts.md)).
  Work that is run is queued and the
  occurrence ends as `started` with `work_admitted`. All other work is closed as
  `refused` with `work_contracts_not_run`, as before: any other goal, and a report that requires `artifact_stored.v1` while that is off.
  `Support::of_this_build()` is the list of what can run.
- `GET /api/v1/responsibilities/{id}/work` and `…/work/{workId}` show the work,
  its attempts and its transitions, to whoever may see the responsibility.
- `POST …/work/{workId}/cancel`, `…/reconcile` and `…/reopen` are for whoever may
  change the responsibility (its owner, or an owner or admin of the organization,
  with `triggers:write`). Each is a transition with its actor and reason, and an
  audit entry.
  - **Cancel** ends work nobody holds at once. For work under attempt it records
    the request, the dispatcher passes it to the run, and the run's end settles
    the work. Uncertain work stays uncertain: cancelling does not release it.
  - **Reconcile** is the only way out of `uncertain`. A person says what they
    found (`done`, `failed`, or `nothing`, meaning verified and not assumed) and
    how they established it; the reason is required. It is refused while the run
    of the last attempt has not ended, because the work could otherwise be tried
    again beside it. It is a person's statement: ORBIT records it and does not
    check it.
  - **Reopen** queues failed or cancelled work again with its attempts again. Its
    next run has a new idempotency key, never the run of the round before.
- Migration 0106 adds three tables and changes no existing one. Running reports
  needed no migration.

### How a report runs

The API runs nothing. A loop on every replica (`work`, every 5 seconds) does
three things in this order, from PostgreSQL alone, so that a missed bus event
delays nothing and a replica that was away renews its leases before anything
treats them as lost:

1. **Follow.** For work under attempt, read the execution its attempt started.
   While it is not finished the lease is renewed, and a cancel requested on the
   work is passed to the execution. When it is finished the attempt ends. Whether
   the owner may still have this done is read for each piece of work in every pass;
   the leases are renewed together, in one statement, before step 2.
2. **Recover.** Work whose lease ran out goes back to the queue, and waiting work
   whose time came is queued.
3. **Start.** Claim queued work and create an ordinary execution for the agent,
   through the same preflight, quota and licence checks as a scheduled run.

Leases that ran out are not taken back in a pass that could not follow everything,
because a read failed or more work is under attempt than one pass follows (200).
Waiting work whose time came is queued in every pass. An attempt that
started a run and then loses its lease becomes `uncertain`, and that must come
from a holder that is gone, not from a read that failed. If the API is away for
longer than a lease (120 seconds), the first pass after it returns renews what it
can still follow before it takes anything back.

What is checked when work starts, again, whatever was true when it was admitted:
the responsibility is active and its frozen version readable, its owner may still
do this, the agent is active, the contract is one this build runs, and an enabled
output delivers the agent's successful runs. A check that fails ends the work as
`failed` with the reason, and so does any other cause that waiting will not
change. A quota, a licence limit or an unavailable harness puts it down for a
minute without using an attempt. A storage failure leaves the claim to its lease.

The execution's input carries the contract (`workContract`) and a task derived
from the goal's own fields (`GoalSpec::task`); a contract holds no free-form
instruction. Its idempotency key is `work:{work}:{run}`, where the run
number counts the runs the work's attempts have started, across reopening; a claim
that was given back before it recorded a run does not count. A dispatcher that dies
between creating the execution and recording it therefore finds the same
execution on the next claim. Callers may not use the `work:` prefix.

| The execution ends as | The attempt ends as | The work becomes |
|---|---|---|
| `succeeded`, a delivery still pending | not yet | stays `active` |
| `succeeded`, an output delivered and answered | succeeded | `settled` / `completed` |
| `succeeded`, no delivery succeeded, or none exists | failed, not retried | `settled` / `failed` |
| `failed`, `timed_out` (a lost worker ends as `failed`) | failed, retryable | `waiting`, then `queued`, until the budget of attempts is used |
| `rejected` | failed, not retried | `settled` / `failed` |
| `cancelled` | stopped | `settled` / `cancelled` |

A written report whose delivery failed is not run again: a second run is a second
report, and a receiver that did answer late would get both. A person can read the
reason on the work.

A failed or lost run of a report is retried and not marked `uncertain`. The run
held no write capability from ORBIT, and the only effect the contract names, the
delivery, is made by the control plane after a successful run and recorded by it.
That reasoning holds for a contract with no write among its actions and for
nothing else; work that may write must end `uncertain` when its attempt is lost.

### What stops work that runs

ADR 0025 says what each change to a responsibility does to a running occurrence.
For work this build runs:

- **Pause:** what runs finishes under its frozen version. Work that has not
  started is refused when it comes to start.
- **Retire, owner lost, a permission or a connection revoked, the agent not
  active:** every pass of the dispatcher checks the authority of running work
  again. When it no longer holds, the work is cancelled with the reason
  (`responsibility_retired`, `owner_lost`, `permission_revoked`,
  `connection_revoked`, `actor_inactive`), the run is asked to stop, and its end
  settles the work as cancelled.
- **At every use:** the worker's context, a credential request and a Git proposal
  of such a run are refused with the same reason, without waiting for the pass.
- **A run refused before a pass saw the change** (a worker claimed it first) ends
  as failed, and its work ends failed with the reason and is not tried again. So the
  outcome is `cancelled` when the dispatcher stopped the run and `failed` when the
  worker's claim was refused; the reason is the same.
- The same holds for a task asked for once, with the requester as owner.
- Tested: pause, retire (before and after a worker's claim), an agent made
  inactive for a responsibility and for an asked task, and a credential request
  for a connection that is gone. Owner loss and a lowered role go through the same
  check and are tested where work starts, not mid-run. A Git proposal is refused by
  the same call and has no test of its own, because no contract that writes runs.

What a run already did is not undone. A report's delivery happens after the run
succeeds, so a run stopped this way delivered nothing. Contracts with external
writes are not run yet; reconciling a write already sent belongs to the change that
runs them.

### A task asked for once

Work does not need a standing duty. `POST /api/v1/work` takes a key and a task
request (`orbit_contracts::task_request::TaskRequest`): who acts, the goal, the
evidence, the actions permitted at most, the connections, and how many attempts of
how many minutes. It has no cadence, no escalation and no history setting.

- **The request is frozen with the work** (migration 0107, `work_items.request`
  with its digest). Every attempt gets its work contract from it, with a `manual`
  source and no responsibility in its authority. A request that no longer matches
  its digest is not run (`request_unreadable`).
- **The key is the caller's.** The same key with the same request is the same
  work, also at the same moment and after it settled (200 instead of 201). The
  same key with another request is refused (409).
- **It is asked for as yourself.** It takes `triggers:write`, and the requester
  must be allowed to use the agent and every connection named, when asking and
  again when an attempt starts. A requester who lost that, or an agent that was
  paused in between, ends the work as failed with the reason, and nothing runs.
- **Asking again is checked again.** A repeated request passes the same checks
  before the existing work is returned, so a retry after the requester lost a
  permission is refused and does not show the work.
- **Only what this build runs is taken.** A request for anything but a report by
  one agent whose evidence is a delivered output is refused with 422, so nothing
  is stored that would never run.

  Note, 2026-12-26: a report by one agent team is taken too. A report by one agent that
  requires its stored artifact is taken only when an owner has turned that on.
- `GET /api/v1/work` and `/api/v1/work/{id}` show work whatever started it, to the
  person who answers for it and to whoever may see all of the organization's.
  `POST /api/v1/work/{id}/cancel`, `/reconcile` and `/reopen` are the controls
  above, for who answers for the work or an owner or admin of the organization.
- The run is an ordinary execution with source `manual`, requested by the asker,
  narrowed and gated like a responsibility's report.

No release contains the dispatcher without this: it was added after 0.41.1. A
build from between that claims asked work fails it with a reason, and failed work
can be reopened.

### Work a team's queue runs

A team's queue keeps running its items exactly as before: its own claim, its own
retries, its holds (#663, #700), its outcome writer. The ledger does not replace
any of that in this build. It keeps **a record of each item beside the queue**,
so that work is one list whatever started it, and each item's attempts and
transitions are read the same way as any other work's.

- **The record is marked** with the item's id (`work_items.queue_item_id`,
  migration 0110). Its key is the item (`queue:<item>`), its occurrence the
  item's external key, its source reference `queue`. The ledger's dispatcher
  never claims, follows or recovers marked work.
- **The queue decides and the ledger copies.** A pass in the work tick
  (`work_runs::follow_queues`) reads the items whose record is missing or says
  something else, and moves each record to where the queue put the item. Which
  move comes next is `orbit_contracts::work::queue_move`, and every move is an
  event the ledger allows where the record stands, written as a transition by
  `team-queue`. Nothing is derived a second time: a hold in the queue is
  `uncertain` in the record, including a cancelled item whose claim the queue
  keeps.

  | The queue says | The record rests |
  |---|---|
  | pending | `blocked` ("waits in its team's queue") |
  | running | `active`, its attempt naming the team run once there is one |
  | succeeded | `settled` / `completed` |
  | failed, cancelled | `settled` / `failed`, `cancelled` |
  | failed, cancelled or pending, and held | `uncertain` |
  | the item was removed | `settled` / `cancelled`; an uncertain record stays uncertain |

  A hold set while the run is still going (from its first write on) is not a held
  item, and an item that succeeded is never held.
- **The record never rests `queued` or `waiting`,** and the lease of a running
  item's record is kept a day ahead. So the dispatcher of a release from before
  the mark, which has no filter, finds nothing to claim or to take back either
  (tested with those statements written out).
- **It writes nothing of the queue.** The pass reads `team_queue_items`, locks no
  row of it, and writes only the ledger's three tables. A store test compares
  every row of a team's queue items and runs before and after each pass, and an
  API test the queue's HTTP answer. The pass also runs between the steps of the
  cancelled-claim scenarios against the GitHub and the GitLab fixture
  (`cancelled_claims`, #700): no row of the queue changes, nothing is sent to
  the source, and every item's record says what the queue says. No scenario
  with a run that writes to a source has the pass in it yet, and no comparison
  with a site's history exists (#679).
- **What the pass reads.** One search per standing, each over a partial index:
  pending and held items and items that ended within the hour (three indexes on
  `team_queue_items`, migration 0110), running items (migration 0065). None of
  the new predicates follows from `status = 'running'`, so the queue's own
  statements keep their plans (the plan test of migration 0065 holds). With 50,000 ended
  items and 20,000 records each of those searches took 0.02 to 2 ms on a
  developer machine. One further search walks every record that ended as
  failed or cancelled (22 ms there) and is made once a minute for each replica.
  A pass takes at most 200 items for each search, oldest first.
- **The record is at most one pass behind** (five seconds). An item that is
  started again and ends between two passes still gets both attempts on its
  record. An item that came and ended between two passes gets its record within
  the hour it ended in. Items that ended more than an hour before the upgrade
  get none: history is not copied in.
- **The record does not say what the item is about.** Its subject is `none` and
  its resource is the queue item, so the ledger's rule of one open piece of work
  for each resource does not hold across queue work: two items about the same
  issue are kept apart by the queue's own key and claim (#700), as before.
- **The ledger's controls are refused for it** (409 on cancel, reconcile and
  reopen under `/api/v1/work`): the item is cancelled, retried and resolved in its
  queue, and the record follows. Who answers for the record is the owner of the
  item's team now. It is shown by the rule for all work, and only to somebody
  who may also see the item's team: a private team's issue titles are not shown
  through the ledger, also where teams are not isolated. A list applies this
  before its limit.
- **Once the item is gone, what was found is said in the ledger.** An item goes
  when it is removed or its team is deleted, also while it is held. Its record
  then stays `uncertain`: what its run changed outside is still not known, and
  the queue that would have resolved it is gone. Reconcile under `/api/v1/work`
  is accepted for such a record, once; cancel and reopen stay refused, because
  nothing would run the work again.
- **A record that is final and differs is left alone.** Completed work is never
  opened again, so if a record says `completed` or `refused` and its item says
  otherwise, the pass does not look for it and writes nothing. Nothing reports
  it either. That can only come from a write that was not the pass's: see below.

Mixed versions. An API replica from before this change does not make or move
records, and its dispatcher cannot take one. Its handlers do not refuse the
ledger's controls for marked work: a cancel or reopen made through it is put
right by the next pass, but **a reconcile through it that says `done` completes
the record for good while the queue still holds the item.** Do not steer queue
work under `/api/v1/work` until every API replica runs this version. Rolling back
leaves the records where they stood; the queue is unaffected.

### What the run is given

The contract's actions are a ceiling, and it is applied by the control plane where
a worker's context is built (`work_runs::narrow_to_contract`), so it holds for
every worker version:

- only connections the contract's authority names stay bound;
- of their capabilities, only those the contract lists as actions, with the effect
  the connector's catalog gives them;
- a binding left with nothing is removed, because an empty list means the
  connector's default reads;
- a contract with no write is run at autonomy level 2 at most, where
  `evaluate_capability` denies every write without an approval path.

The same narrowing decides which connection's credential a worker is handed for
the run. An execution that carries a contract this build does not run is refused
when its context is built. It is never given the agent's own grants instead.

**An API replica from before the narrowing does not take these runs.** The
narrowing is in the API that serves the worker, and an earlier replica does not
know it. During a rolling upgrade such a replica could otherwise claim an
execution a newer one created and hand the run the agent's own grants. Two things
stop it, for two kinds of earlier replica:

- **Release 0.41.1 and earlier** take any queued execution; they read no
  requirement written on it. The limit is therefore in the database, where every
  release has to pass it (migration `0111`): a statement that takes an execution
  whose input carries a work contract out of the queue must itself write
  `executions.narrowing_claimed_at`. The three claims of this release do. A
  statement of an earlier release does not name the column, a trigger leaves the
  row as it was, and that replica answers its worker that there is nothing to
  claim. A value left by an earlier claim does not count, so a run given back to
  the queue is still shut. Cancelling or failing a queued run is not affected.
- **A build with worker requirements but without the narrowing** (between #703
  and #808; no release) also meets the requirement
  `control-plane:narrows-work-contract`, written with the execution. It has the
  shape of a worker requirement and no worker declares it: the API that serves a
  claim adds it to what it credits.

The first version of this section named only the second and said it covered every
earlier replica. It did not cover a released one; the trigger does (#739).

- Rolling upgrade: nothing to do. Report runs wait for a replica of this release.
  While an earlier replica is still answering, a worker that polls it is told
  there is no work for as long as a report run is the oldest it could take.
- Rollback to 0.41.1 or earlier is not possible on this database without
  restoring it: those releases do not start against migrations they do not know.
- A launch an earlier replica starts for such an execution (Jobs mode; in 0.41.1
  the API claims the execution before it starts the worker) fails with "execution
  was no longer queued for this launch", and the execution stays queued. Read in
  the 0.41.1 source, not run against it.
- **A later call answered by an earlier replica is refused.** A worker that took
  the run from this release can, while a 0.41.1 replica is still answering, have
  a later call land there. That replica narrows nothing, so it must serve none of
  them. Every worker route of 0.41.1 that takes an execution (context, running,
  events, complete, cancel, approvals, a connection's credential) first compares
  `executions.worker_token_id` with the caller's token and answers 404 when they
  differ. For a run from a work contract that column therefore holds a value no
  token has, and the token that claimed it is kept in
  `contract_worker_token_id`, which only this release reads (migration `0112`,
  `serving_token(...)`). A trigger does this for every statement that binds a
  worker to such a row, whichever release wrote it; a row that is not held by a
  worker holds no token at all.
  - What a 404 from the earlier replica does to the run, read in the worker:
    a `running` or `complete` report is sent again for about 90 seconds by a
    worker of this release, so it can reach a replica of this release; a 0.41.1
    worker takes the 404 as the answer, and the run then fails before its
    harness starts, or its result is not recorded and the run ends when its
    lease does. The cancel poll logs the failure and goes on. Events are tried
    a few times and dropped. A context, credential or approval request fails
    inside the run. The earlier replica does not renew the run's lease.
  - What that does to the work: a failed, timed-out or lost report run is tried
    again within `attemptsPerOccurrence`. An occurrence can use up its attempts
    during the upgrade and settle failed. It is not served un-narrowed.
  - The worker routes of 0.41.1 that take an execution all pass that check
    (memory included). The one that takes none hands out a worker profile's
    environment, which no contract narrows in this release either (#703).
  - Read in the 0.41.1 source and tested against the statements it reads the
    token with. Not run against a 0.41.1 binary.

**What this does not contain.** The narrowing is about what the tool broker
allows. It does not limit the harness's own tools on the worker: a shell, the
filesystem, the network, or a credential a worker profile puts in the
environment. A report run is therefore a run that ORBIT gives no write capability,
not a run that can change nothing. Containing the worker is #703.

**What the evidence says.** `output_delivered.v1` reads the control plane's own
delivery records for the execution: at least one output was delivered and its
receiver answered with success. It reads nothing the agent said. It does not judge
the report: not its sections, not whether it is true.

Of a responsibility's budgets, attempts for each occurrence and minutes for each
attempt (as the execution's time limit, never above the agent's own) are applied.
Occurrences for each day is not.

Note, 2026-12-26: occurrences for each day is applied too. A tick above the limit is
skipped with `daily_budget_exhausted`; see the table in
[ADR 0025](0025-owned-responsibilities.md#what-is-stored-and-what-is-enforced).

### A team's run from a contract

Work whose actor is a team is run by the team: the dispatcher starts one run of
the team for an attempt, the team's own loop moves it from step to step, and the
dispatcher follows the run to its end and settles the work from it.

A team's run is many executions, one for each step, started over time by whichever
API replica takes the run's turn. So the contract has to hold for each of them and
against each replica:

- **The run is shut to earlier replicas from its first row.** A run whose input
  carries a work contract is inserted with `team_runs.advance_claimed_at` a hundred
  years ahead. That column is the lease every release takes before it starts a
  run's next step, and an earlier release takes it only when it is empty or
  expired, so it never gets a turn. This release takes the turns of such a run on
  a column of its own, `work_advance_claimed_at` (migration `0113`), and leaves
  the first one as written. This matters because the last release (0.41.1) starts
  a step of a run that carries a contract as an ordinary step, with everything the
  team and the agent may do; the refusal in step start exists only since the
  contract did, and no release contains only that.
- **Every step carries the contract.** Step start copies it from the run into the
  execution's input, so each step is written with the requirement above and is
  narrowed where its context is built. A run that carries a contract and is not
  shut (it was not started as a work run) starts no step and ends with the reason.
- **A step also asks for `control-plane:narrows-team-work`.** A build from main
  between #808 and this change (no release) credits
  `control-plane:narrows-work-contract`, narrows only a run whose contract names
  its agent and refuses the context of any other. It must not claim a team's
  step, and with what it credits it cannot: the step stays queued. A released
  API (0.41.1 and earlier) is stopped where every claim is, by the trigger of
  migration `0111`, because the step's input carries the contract.
- **The contract names the team; the step's agent comes from the run's frozen
  definition.** A contract is run only by the team it names, in the organization
  it names. A native team is refused: its members run inside one harness, where
  the control plane narrows nothing.
- **What the team shares stops at the contract.** Of the team's shared
  connections a step is given those the contract names, and of its environment
  mappings none, since no contract names one. The step is written that way, and
  the worker API reads it that way again.
- **A contract with no write fixes each step's autonomy** at level 2 at most,
  never above what the team's own policy gave the step.
- **The run's key is the platform's.** `work:` keys are refused on
  `POST /api/v1/agent-teams/{id}/runs`, and a run that already holds the key of a
  piece of work without being its run (another team, or no such contract) is
  never returned as that work's run.

Mixed versions, in addition to the list under "What the run is given":

- Rolling upgrade: a team's work run does not advance and its steps are not
  claimed until a replica of this release takes them. A step this release
  claimed is refused on every execution route of an earlier replica, as a report
  run is (migration `0112`), with the same cost: a step whose calls land there
  can fail, and the team run fails with it.
- `POST /api/v1/team-runs/{id}/rerun` answered by a 0.41.1 replica copies an
  ended run's input, contract included, into a new run and would start it as an
  ordinary run of the team. The database refuses both statements (migration
  `0114`): a team run that carries a contract is not written unless it is shut,
  and no step of a run that carries a contract is written without the contract.
  That replica's rerun then fails with a database error and leaves nothing (its
  statements were read in the tag and the refusal tested with them; no 0.41.1
  binary was run). This
  release refuses the rerun before it writes (409).
- No completion policy applies to a run from a work contract. Its steps are given
  no check plan and no delivery attempt, and the readers of a run's policy keep
  refusing such a run, so a check receipt sent for one of its steps is refused
  (tested) and a write intent or Git proposal meets the same readers.

How the dispatcher runs it:

- **Start.** One run of the team for an attempt, under the key
  `work:{work}:{n}` that an agent's run would have. Refused before anything runs
  when no enabled output of the team delivers its successful runs. While the team
  runs anything else the work waits, as the team's scheduled runs do. Each step is
  checked for the contract's owner, not for whoever started the run.
- **A first step that cannot start.** A run whose first step did not start is
  taken away again, so it does not hold the key of the work's run and does not
  count as the team's running run. When the cause is a delay (a harness with no
  worker, an agent at its hourly limit) the work waits and no attempt is spent;
  any other cause refuses the work.
- **Which teams.** A pipeline. A native team and a team with a workflow are
  refused at start, before a run is written. `runsWork` is still `true` for
  their responsibilities: it says what the contract's kinds are, not what the
  team is.
- **A run nothing follows.** A running run of a team that was written for a
  piece of work which is settled or gone is cancelled on the dispatcher's pass.
  That is the run of a dispatcher that stopped before recording it, whose work
  was then cancelled or reconciled.
- **A dispatcher that stopped between the run and its first step.** The run is
  shut to everything but its turn, so nothing else would start it. The next
  dispatcher finds it by its key (same team, same contract but for the attempt it
  names) and starts the step under the run's turn. A run found already ended is
  the attempt's run all the same, and its end settles the work.
- **Evidence.** `output_delivered.v1`, read from the team run's own deliveries:
  the run succeeded and an output of the team was delivered and answered. An
  output of every agent's runs is not the team's.
- **A failed run** is tried again within the occurrence's attempts when the
  contract names no write. Under any other contract what it changed is not known
  (no such contract is run by this build).
- **Time.** A team's run has no time limit of its own, so the dispatcher keeps
  `minutesPerAttempt` from the moment the run was written. A step that waits for
  a person counts. A run over its time is cancelled and the attempt failed; a
  dispatcher that stopped between the two is finished by the next one, which
  reads the reason on the run.
- **Cancel, both ways.** Cancelled work cancels the run and its steps; a run
  cancelled directly cancels the work. Work whose responsibility was retired or
  whose owner lost the right is cancelled with its run.
- **Where it rests before this release runs it.** Nowhere special. Release 0.41.1
  has no ledger, so no released replica claims work. A build of main from before
  this change (no release) claims a team's work and settles it `refused`, which
  is what that build did with it anyway; reopen it after the upgrade.

Limits: a lease lost after the run started leaves the run going and the work
`uncertain`, as for one agent's run; the run still delivers. Tested with a
pipeline of two steps and the mock path (a worker's HTTP
calls made by hand, a local receiver). Not run with a workflow team, a real
harness, or a 0.41.1 binary. Steps do not hand typed evidence to each other
(#740).

## What it does not do

- **Only a delivered report runs**, by one agent or by a team. Everything else is
  admitted and refused.
- **Existing paths are not routed through it.** Manual runs, schedule triggers and
  GitHub and GitLab queue items keep their own records and rules. Queue items
  have a record in the ledger that follows them ("Work a team's queue runs");
  the ledger owns nothing of them: no claim of a queue item is fenced by the
  ledger. Their history
  is untouched: the tests compare the queue's rows and answers before and after
  the ledger's pass. No comparison was made on a site's own history across an
  upgrade (#679).
- **No worker declares what contracts it runs.** None needs to for a report,
  because the limit is applied before the worker sees the run.
- **Not run against a real harness.** The tests drive a worker's HTTP calls by
  hand and deliver to a local receiver. No report has been written by a model
  through this path.

## Consequences

- An older replica during a rolling upgrade does not know the new tables and does
  not write them; it ends an occurrence as skipped without work. The occurrence is
  still recorded. Rolling back past migration 0106 needs a database restore.
- The next change that runs work has one place to claim it from, and has to
  write `started_at` before its first outside effect for rules 6, 7 and 9 to hold.
- The holder's calls (renew, end, put down, hand off) are addressed by work id and
  generation and take no organization. Whoever exposes them to workers has to
  check the worker's organization first.
