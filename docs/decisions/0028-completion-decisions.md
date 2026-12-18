# 0028 — Completion is decided from records and kept

Status: proposed (#741). Builds on [ADR 0023](0023-work-contracts.md) (work
contracts and their evaluators) and [ADR 0026](0026-work-ledger.md) (the work
ledger). The delivery result of a code goal ([ADR 0019](0019-github-completion.md),
[ADR 0020](0020-shared-delivery-contracts.md)) is unchanged.

## Context

Three things are easy to take for one another:

- how a run ended (an execution's or a team run's status),
- what the source was told (issue sync, a queue's labels),
- whether the goal was met.

For code goals the third is a stored delivery result, decided by one evaluator.
For everything else the dispatcher of ADR 0026 compared delivery rows inline and
wrote only a sentence to the work's history. What it compared, with which records,
and what it set aside was not kept, so it could not be shown or checked later.

## Decision

Whether an attempt met its work contract is a **decision**: a record made by one
function from records the platform made itself, stored once, never changed.

- `orbit_contracts::work_decision::decide(contract, bound, facts, now)` is a
  function of its arguments. It reads no clock, no database and no network.
- A **fact** is a record the control plane or the broker made: today, a delivery
  of the run's output. It names what it is about: tenant, work, attempt, run and
  subject. Nothing in a fact is something the agent said, and the run's status
  and answer are not arguments.
- The **bound** says what the decision is about: tenant, work, the attempt the
  contract names, the run (an execution or a team run), the moment the run was
  written (evidence counts from there) and until when evidence that is not there
  may still come.
- A fact that is not bound to exactly that tenant, work, attempt, run and subject,
  or that is dated after the decision, is **set aside with the reason** and
  decides nothing. It stays in the record under `rejected`.
- Each requirement of the contract gets a state: `satisfied`, `insufficient`,
  `expired`, `partial`, `denied`, `uncertain` or `unsupported`. None is folded
  into a plain "failed".
- The outcome is `completed` only when every requirement is satisfied;
  `unsupported` when one names an evaluator this build has no code for;
  `not_completed` when one is known not to be satisfied; `uncertain` otherwise.
- While evidence may still come the answer is **pending**, and nothing is stored.
- The contract that is decided is the one the run carried, not the responsibility
  as it is now.

### What is kept

`work_decisions` (migration `0115`): one row for an attempt, with the decision,
the contract the run carried, the evaluators by name and version, and the clock.
The decision holds the facts it accepted, so `Decision::replay` decides again from
the record alone.

- The row is written **in the transaction that ends the attempt**, under the
  work's fence. There is no attempt that ended on a decision that was not kept,
  and no decision for an attempt that goes on.
- The database refuses to update or delete a row. It goes only with its work,
  and work is deleted only with its organization.
- A stored decision is the one that counts. It is read back, not made again, also
  when its records change afterwards or a later build would decide otherwise.
- A fact's tenant and run are read from the delivery record itself. A delivery
  record names no work and no attempt; those follow from its run, which belongs
  to one attempt. So in a stored decision `rejected` is empty unless the query
  that reads deliveries is wrong: the check is a second lock, not the first.
- A delivery with a status this build does not know is not guessed at. The
  attempt waits until the record has a status this build knows; a warning is
  logged on every pass. Nothing ends that wait but cancelling the work: a run
  that has ended is past its time budget. Untested, because no release writes
  such a status.
- A delivery whose lease ran out after its last send has no answer, whatever an
  earlier send was told. The delivery loop clears `response_status` when it
  gives such a delivery up, so it is `uncertain` and not `denied`.
- A run that no longer carries a contract this build can read ends the attempt
  as failed, with no decision.
- An output's address is a secret and what was sent is not evidence. A delivery
  fact holds the delivery's id, the output's id, the status and the receiver's
  status code.
- `GET /api/v1/work/{id}` and the responsibility's work address return the
  decisions beside the attempts.

### Evaluators with code

| Evaluator | Reads | States it gives |
| --- | --- | --- |
| `output_delivered.v1` | the delivery loop's records of this run | `satisfied` (one delivery succeeded), `denied` (a delivery ended and its receiver had answered with a refusal), `uncertain` (deliveries ended with no answer from a receiver: the report may have arrived), `insufficient` (none was made, or all were skipped), `expired` (only records from before the attempt), pending while one is being made |
| `artifact_stored.v1` | the artifacts this run stored ([ADR 0029](0029-typed-artifacts.md)) | `satisfied` (the artifact is there as it was stored), `denied` (it was revoked), `uncertain` (its content is missing or does not have its digest), `insufficient` (none was stored under that name and kind), `expired` (only one from before the attempt). Never pending: only a running execution stores |
| `resource_read.v1`, for a `health_investigation` only | the control plane's own reads of the subject | `satisfied` (the subject itself answered during the attempt), `insufficient` (it was not there, another object was at its place, or no read was made), `denied` (the read was refused), `uncertain` (no usable answer, reads that disagree, or an identity that cannot be established), `expired` (only reads from before the attempt), pending until the quiet time is over when nothing read says anything about the subject |

`artifact_stored.v1` looks for one artifact: its name is the requirement's id, and
its kind is the one the goal asks for. A report asks for a `report` and an
investigation for a `finding_set`; another goal has no kind yet, and gives
`unsupported`. A name that an artifact cannot have (an id
with `.` or `:`) is never satisfied. What the artifact says is not judged, and a
decision that was stored stays what it is when the artifact is revoked later.

The facts are the artifact's own record: its organization, work, attempt and run
were written by the control plane when it was stored. Its content is read to compare
it with its digest and is not part of the decision. Only what a contract requires is
read, so a report that has to be stored does not wait for an output that also
delivers it.

#### The read of an investigation

**Nothing makes these reads yet, and no investigation is started.** The rule is here
with its examples; the request to the cluster and its record come with the change
that reads Kubernetes identities (#745).

- A read names two things: the subject that was **asked for**, which binds the fact
  like any other, and the object that **answered**, with its own ids. An object
  deleted and created again under the same name is therefore kept and shown as
  another object. It is not set aside as a record that does not belong here.
- A subject the contract knows by place only is `uncertain`, whatever was read: ADR
  0023 does not treat two such names as the same object. An investigation can be
  completed only when its contract carries the cluster's UID and the object's.
- Reads that contradict each other are `uncertain`. The last one is not taken as the
  right one. A refused or unanswered request beside a read that worked changes
  nothing.
- `satisfied` says that the subject was there and was read by ORBIT during the
  attempt. It says nothing about the subject's health and does not check the
  agent's findings against what was read. The revision is kept and not compared.
- An investigation's artifact is a `finding_set`. The contract's `maxFindings` is not
  enforced by the decision.
- After a change, a read counts only when it comes after the change. An evaluator is
  given only its own kind of facts, so it cannot see that order: for an
  `approved_recovery` this evaluator answers `unsupported`.

`Support::of_this_build()` names the first two: this build runs work that requires
them. Whether
work that requires `artifact_stored.v1` is **started** is a setting of the
installation, off by default ([ADR 0029](0029-typed-artifacts.md)). A run that was
started is decided whatever the setting says when it ends.

Every other evaluator of ADR 0023 gives `unsupported`. That includes
`code_delivery.v1`: a code goal keeps its own stored delivery result and is not
decided here.

### Worked examples

`cargo test -p orbit-contracts --test work_decision`, on the fixtures of ADR 0023:

| Case | Result |
| --- | --- |
| One delivery failed, one succeeded | `completed`, resting on the one that succeeded |
| The same inputs again, and the stored record replayed | the same bytes |
| Nothing recorded, inside the quiet time | pending |
| A delivery still being made | pending |
| Nothing recorded after the quiet time | `not_completed`, `insufficient` |
| A receiver answered and refused | `not_completed`, `denied` |
| The delivery gave up with no answer | `uncertain`, `uncertain` |
| Every delivery skipped | `not_completed`, `insufficient` |
| A fact of another organization, work, attempt or run; a team run with the execution's id; another subject; a date after the decision | set aside; `insufficient` |
| Only a delivery from before the attempt | `not_completed`, `expired` |
| This run's delivery failed and another run's succeeded | `not_completed`, `denied` |
| A recovery, a code goal | `unsupported`, also with a delivery that succeeded |
| A stored report: its artifact is there | `completed` |
| The artifact has another name or kind, or there is only a delivery | `not_completed`, `insufficient` |
| The artifact was revoked; its bytes changed | `not_completed`, `denied`; `uncertain`, `uncertain` |
| Artifact and delivery required, one of them shown | `not_completed` |
| An investigation: the subject answered, and its findings are stored | `completed` |
| Its findings are stored and ORBIT did not read the subject, or the other way round | `not_completed`, `insufficient` |
| The subject answered at another address, with the same UIDs | `completed` |
| The object was deleted and created again; the same place in another cluster; nothing there | `not_completed`, `insufficient` |
| The read was refused; it got no usable answer | `not_completed`, `denied`; `uncertain`, `uncertain` |
| The object that answered has no UID, or its cluster has none | `uncertain`, `uncertain` |
| The subject was there in one read and gone or replaced in another, in either order | `uncertain`, `uncertain` |
| The only read is from before the attempt | `not_completed`, `expired` |
| A recovery with a read of its subject | `unsupported` |

## What it does not do

- **Two evaluators that run**, both for a report. The rule for an observation
  (`resource_read.v1`) has no reader: nothing in the control plane reads a subject
  yet. A bounded change with its postcondition (`approval_recorded.v1`,
  `effect_receipt.v1`, and a read after the effect) has no code, and needs an
  evaluator that sees the order of those records. There is no goal kind for "nothing had to
  be done"; it needs a contract change.
- **It does not judge the report.** A delivered empty report is delivered.
- **Code goals are not moved.** Their delivery result stays where it is; bringing
  it under this record is open.
- **`partial` is named and not produced** by the evaluators there are.
- **The ledger has no outcome for "not known".** Work whose decision is
  `uncertain` settles as `failed`, as it did before; the decision says which it
  was. It is not run again: a second run is a second report.
- **Work that settled before this change has no decision.** Its history is the
  sentence it had.
- **No page shows it.** The decision is in the API only.

## Consequences

- The reasons in a work's history are the ones they were: the decision's reason
  is the sentence the dispatcher wrote before.
- An API replica from before this change settles a report without a decision.
  During a rolling upgrade some attempts have none. Rolling back past migration
  `0115` needs a database restore.
- The decision's clock is the deciding replica's, moved forward to the newest
  record it reads, because those carry the database's time.
- A build that does not know a kind of finding cannot read a decision that holds one.
  The change that starts investigations has to make sure that every replica knows
  `resource_read` before one is stored.
- Adding an evaluator is a variant of `Finding`, a function beside
  `output_delivered`, and examples. A new version of one is a new name; stored
  decisions keep the name they were made with.

## Evidence

- `crates/orbit-contracts/tests/work_decision.rs`: the table above.
- `a_completion_decision_is_kept_with_the_attempt_and_is_not_made_again`
  (`orbit-api`): nothing is stored while the delivery may still be made; the
  stored record replays to itself; changing the delivery row, disabling the
  output and retiring the responsibility, then a new connection to the same
  database and another dispatcher pass, change nothing; UPDATE and DELETE are
  refused; a refused delivery is `denied` and the receiver's error text is not in
  the record; reopened work gets a second decision and the first is unchanged; a
  delivery that gave up unanswered is `uncertain`; a run without its contract has
  no decision; deleting the work takes its decisions; a cancelled attempt has
  none. A fact that is wrongly bound is tested in the contract crate only.
- `a_teams_report_runs_through_its_steps_and_completes_when_its_output_was_delivered`:
  the decision of a team's work is bound to the team's run.

These controlled tests simulate worker calls and use a local receiver. The
pool reconnection test leaves the database process running.

Run `scripts/test-decision-restart.sh` with Docker for a separate process
restart check. It creates a disposable PostgreSQL container, records agent
and team report decisions through the API tests, restarts PostgreSQL and
checks the server start time. A fresh process replays each saved contract and
decision and checks for exact agreement. The script compares the decision
rows before and after restart and replay, then removes the container and its
volume. This covers a clean restart. Crash recovery and live worker delivery
remain separate checks.
