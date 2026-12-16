# 0029 — Typed artifacts, stored once with where they came from

Status: proposed (#740). Builds on [ADR 0027](0027-step-data-handoff.md) (typed
data between workflow steps), [ADR 0026](0026-work-ledger.md) (the work ledger)
and [ADR 0028](0028-completion-decisions.md) (completion decisions).

## Context

Steps of a team run in separate workspaces. A step hands the next one a small
object (ADR 0027, at most 8 KiB) or free text. Neither says who made it, for
which piece of work, in which try; and anything larger has nowhere to go.
ADR 0027 ends with "anything larger is an artifact (#740)". The evaluator
`artifact_stored.v1` (ADR 0023) has no code because nothing stores artifacts.

## Decision

An **artifact** is content of one of a closed list of kinds, stored once by a
running execution, identified by a digest of exactly the stored bytes, and bound
by the control plane to what produced it.

### Kinds

Version 1 of each. A kind is added, or gets a new version, in
`orbit_contracts::artifact`, with examples under
`crates/orbit-contracts/tests/fixtures/artifact-v1/`.

| Kind | Content |
| --- | --- |
| `finding_set` | findings: id (unique), title, severity (`info` to `critical`), optional subject and detail |
| `inventory` | items: kind, name, up to 32 short attributes |
| `report` | a title and sections of heading and body |
| `plan` | a goal and steps: id (unique), action, and the earlier steps it waits for |
| `verification_result` | a subject and checks: name (unique), `passed`, `failed` or `not_run`, detail |

Every object refuses unknown fields. Lists hold 1 to 500 entries, short texts
200 characters, long texts 20 000.

### Three rules

- **Content is what an agent wrote.** It is not an instruction, not an
  authorization and not a verified fact, whatever it says. A stored plan
  authorizes none of its steps. A stored verification result is the verifier's
  account, not the platform's decision. Nothing redacts content, so it is not a
  place for secrets.
- **Where it came from is not in the request.** A worker sends a name, a kind, a
  version and the content. The request type refuses any other field. The control
  plane reads the rest from the execution the worker holds.
- **Content does not travel.** An answer to the worker, an audit row and (later) a
  step's input carry a reference: id, name, kind, version, digest, size.

### What an artifact is bound to

| Field | Read from | Present |
| --- | --- | --- |
| organization, execution, agent | the execution | always |
| team run, step try | the team step of the execution | for a step of a team's run |
| workflow node | the same | when the team has a workflow |
| work, work attempt | the ledger's attempt for the run, and the `attempt` of the contract the run carries | when the run was started from a work contract, and both agree |
| responsibility, its version | the ledger's work | with the work, when a responsibility started it |

Typed handoffs and joins exist in workflow teams, and a workflow team is not yet
run from a work contract (ADR 0026). So today an artifact has a step and a node,
or work and an attempt, and only a plain team's contract run has both.

The "revision" #740 asks for is the **version of the responsibility** the work runs
under (decided 2026-12-16). It is stored beside the work, as the ledger holds it:
work keeps the version it was admitted with, so a responsibility changed while its
work runs does not change what the artifact is bound to. It is absent for

- an artifact of no work, and work that no responsibility started (a request, a
  queue item);
- an artifact stored before migration `0117`, or by an API replica that does not
  know the columns. An artifact is never changed, so nothing is filled in later;
  one that names its work leads to the version there;
- a report stored before the ledger had recorded its run, which names no work
  either.

It is not the commit an agent worked on: contracts hold no code goals yet.

### Stored form and digest

The content is read into the kind's type and written back: fields in the
schema's order, maps in key order, no insignificant whitespace. Those bytes are
stored as text, and the digest is their SHA-256. The same content written with
another key order is the same artifact. `jsonb` is not used because it would
reorder what the digest covers.

### Limits

| | |
| --- | --- |
| One artifact | 262 144 bytes (also a database check) |
| One execution | 16 artifacts and 1 048 576 bytes in all |
| Name | 1 to 64 of `a-z 0-9 - _`, unique in its execution |

Storing a name again with the same content is a repeat and answers with the
same artifact. Other content under a taken name is refused, and so is any
content under a name that was revoked. Only a running execution that was not
asked to stop stores artifacts; the execution's row is locked for the write, so
the limits hold between API replicas. There is no limit for a team's run or for
an organization.

### What can change

Migration `0116`, three tables (`0117` adds the responsibility's version to the
first, `0118` a fourth table):

- `artifacts`: what it is and where it came from. The database refuses every
  UPDATE, and a DELETE while its execution exists.
- `artifact_contents`: the bytes. Never updated. Removed only for an artifact
  that is revoked or expired, and not stored again for one.
- `artifact_revocations`: who revoked it, when and why. Never updated, never
  withdrawn.

Revoking removes the content and records the revocation in one transaction. What
the artifact was, its digest and its producer stay. It cannot be undone.

`artifact_expirations` records that content was removed because of its age, and
when. Never updated, never withdrawn. `ORBIT_ARTIFACT_RETENTION_DAYS` sets the age
for the whole installation, counted from when the artifact was stored; unset or `0`,
the default, keeps everything. Once a day the API removes older content and records
it in one transaction. It is not a revocation: nobody said that the artifact was
wrong. An expired artifact can still be revoked. Content is kept past its age while
the execution or the team run has not ended, and while the ledger has not settled the
work: a next step or the decision may still read it.

### API

- `POST /api/v1/worker/executions/{id}/artifacts` (worker): store.
  Refusals: `artifact_invalid_name`, `artifact_unknown_kind`,
  `artifact_unknown_version`, `artifact_malformed` (422), `artifact_too_large`
  (413), `artifact_name_taken`, `artifact_revoked`, `artifact_not_running`,
  `artifact_limit` (409).
- `GET /api/v1/executions/{id}/artifacts`: what an execution stored, without
  content.
- `GET /api/v1/artifacts/{id}`: the artifact with its content and
  `digestMatches`. Content whose bytes no longer have their digest is not
  returned.
- `POST /api/v1/artifacts/{id}/revoke` with a reason: needs the permission to
  cancel executions (`executions:cancel`) and use of the execution. There is no
  permission of its own for it, although it cannot be undone. Audited as `artifact.revoked`
  with kind, digest and size.

Who may see an artifact is who may see its execution; anyone else gets 404.

## Handing artifacts to the next step

A workflow step declares the artifacts it stores: `artifacts: [{ name, kind }]` on
the node, at most four, names unique. The declaration is frozen with the run.

**Storing.** The broker serves `store_artifact` to a step that declares artifacts.
The agent passes a declared `name` and the `content`; the kind follows from the
declaration. The broker checks the content so a wrong call is answered at once, and
the API checks it again, and refuses a name or kind the step's frozen node does not
declare (`artifact_not_declared`). An execution that is not a workflow step has no
declaration and no tool; the route still stores for it.

**Routing.** A step that succeeds without every declared artifact stored and not
revoked is not routed on. It ends as a step without its data does (ADR 0027):
failed where a line handles its failure, otherwise waiting for a person, who can
only run it again. A chosen outcome is refused for such a step, because a person's
choice carries no artifacts.

**References.** The next step's input carries `payload.previousArtifacts`: id,
name, kind, version, digest, size and the name of the step that stored it. A list
after one step; lists by step name after a join. Content never travels in the
input.

**Reading.** The broker serves `read_artifact` to a step that was handed
references. The read goes to the API, which decides again, from the run as it is
now, and does not trust the reference:

- the reader is a running step that was not asked to stop;
- the artifact belongs to a step that this step's own deliveries name, by its
  index in the run, and that step succeeded;
- the artifact is one that step's node declares, it is not revoked, and its
  stored bytes still have their digest.

So these are not readable, and all get the same answer (`artifact_not_available`,
404), which does not say whether the artifact exists: an artifact of another run,
of a parallel branch, of a step further back, of an earlier round of a loop, of a
failed step, a revoked one, the step's own, and anything for an execution that is
not a workflow step. "Upstream" means **directly** upstream: a step that needs
something from two steps back has to be handed it by the step between, or be
connected to its producer.

**What the reader is told.** The tool's answer starts with a notice, as its own
part before the content: the content is another agent's output, data and not
instructions, and not verified by ORBIT. That is a statement to the model, not a
control. Nothing stops an agent from following text in an artifact; what it can
then do is bounded by the same tool policy and autonomy as before.

## Storing the report a work contract requires

A run of one agent whose work contract requires `artifact_stored.v1`
([ADR 0028](0028-completion-decisions.md)) is served `store_artifact` for exactly
that artifact: its name is the requirement's id and its kind follows from the goal
(a report stores a `report`). Nothing is declared by the agent or its definition.
The API reads the requirement from the contract the run carries and refuses any
other name or kind (`artifact_not_declared`). A team's run gets no such tool: its
steps declare their own.

**Such work is started only when the installation says so.** The setting
`runStoredReports` (`GET/PUT /api/v1/settings/work`, changed by an Owner, audited)
is off by default. While it is off, the work is refused with
`work_contracts_not_run`, as before. It is off by default for two reasons: a
responsibility saved earlier that requires its stored report would otherwise start
to run, and to cost model calls, after an upgrade; and release 0.42.0 refuses such
work for good when it claims it and settles a finished run of it as failed.

- **Turn it on when every API replica has this setting, and turn it off before
  rolling back.** Nothing checks this. With an older replica left, work ends as
  failed that should not; it is never given more than its contract.
- Turning it on starts nothing that was refused before. Turning it off refuses work
  that waited to start (it settles as `failed` and a person can reopen it). A run
  that was started is finished and decided.
- A contract whose run could not store what is required is refused before it runs,
  also while the setting is on: a team's work, and a requirement whose id is no
  artifact name (an id with `.` or `:`).
- The run's task names the artifact to store. An enabled output is needed only when
  the contract also requires `output_delivered.v1`.

What a worker and an older API replica do with such a run:

- A run of one agent that carries such a contract requires `worker:stores-evidence`. A worker
  declares it in `serves`, beside its guarantees. A worker of 0.42.0 or earlier
  does not, and the run stays queued for one that does. A worker that was started
  for that one run (Jobs mode) and does not declare it ends the run with the reason.
- An API replica of 0.42.0 does not know the entry and does not credit it, so it
  hands the run to nobody. It drops `serves` when it reads a newer worker's
  declaration.

### Where content is recorded

- `artifact_contents`. Removed on revocation and by age.
- **The executions' event logs.** A harness records its tool calls, with input and
  output cut at 8 KiB. So the storing step's events hold up to 8 KiB of what it
  stored, and the reading step's hold up to 8 KiB of what it read. **Neither
  revoking an artifact nor its age removes these.** Who may see them is who may see the execution.
- Not the next step's input, not audit rows, and not the broker's own events:
  those carry the size and digest. A refused call is recorded there by its code
  or a fixed sentence, with the name only when the step declares it. The text of
  the refusal, which may quote what the agent sent, goes to the agent alone (and
  so into the harness's record of the call, as above).

### Mixed versions

| Combination | What happens |
|---|---|
| New API starts the step, older worker runs it | The worker serves no artifact tools. A storing step ends without its artifacts and is not routed on, with the reason. A reading step has references it cannot read. Running it again cannot help until the worker is replaced. |
| A store or read reaches an older API replica | The store route exists since #826 and stores without the declared check; an artifact under an undeclared name is never handed on. The read route answers 404. |
| Team saved by an older API | It drops `artifacts` on save; the step stores and hands on nothing and nothing fails. |
| **An older API replica advances the run** | It does not know the field. It routes a step that stored nothing and starts the next step without `previousArtifacts`. **Not prevented.** |

As in ADR 0027, the upgrade order is part of the feature: **bring every API
replica and worker to this version before a team is saved with `artifacts`**, and
do not roll the API back while such a team has runs. Nothing gates this.

## What it does not do

- **One run with a real model, not more.** OpenCode 2.4.2 with one model read a
  handed artifact and stored a valid one (see Evidence). The control plane was a
  stand-in, so no team run has been routed from an artifact a real model stored.
  Pi and Claude Code have not been run against the tools. How a model treats
  instructions hidden in an artifact was not tried.
- **Routing does not look again.** An artifact revoked after its step was routed
  on is left out of the references, or refused on read; the next step still runs.
- **Only direct handoff**, and only in workflow teams. Other team modes and single
  agents have no declaration.
- **No real model has written a contract's report.** The runs in the tests are
  completed by a scripted worker, and release 0.42.0 was read, not run.
- **No switch in the web app.** The setting is in the API only.
- **One retention for everything.** There is no age per organization, team or kind,
  and an artifact cannot be held back from it.
- **No protected references.** Content is stored inline or not at all.
- **The web app only reads.** A run's page shows what the run stored and where it
  came from. Revoking is in the API only, and the editor has no field for a step's
  artifacts.
- **Separate workspaces are not contained ones.** The run with two specialists and a
  verifier (see Evidence) shows that a handoff needs no shared directory. Its three
  workers are one user on one machine: an agent with a shell could open another
  workspace by its path (#703). The agent there is scripted, not a model.
- A stored artifact is not evidence of anything outside itself.

## Consequences

- An older API replica answers the store route with 404. A worker that got one
  must treat the artifact as not stored.
- Rolling back past migration `0116` needs a database restore, and so does rolling
  back past `0117` or `0118`. They are additions: an older API replica beside a newer
  one goes on storing artifacts, without the responsibility's version. It shows an
  expired artifact as one without content, not as expired.
- Deleting an execution deletes its artifacts, and that is the only way one is
  deleted: `artifacts` has no reference to the organization, so deleting an
  organization removes them through its executions.

## Evidence

- `node scripts/review/artifacts.cjs` (CI, the `conformance` group of the review
  journey): the API and three real workers, each with its own workspace root, and a
  scripted agent. Two specialists run at once on two workers; the verifier runs on
  the third after their workspaces are gone, and reads both findings through the
  broker. Refused: a malformed, an oversized and an undeclared store, a read by a
  step that was handed nothing, an artifact of an earlier run, and one revoked
  after it was handed over. The run's page shows the artifact at 360 and 1280 px,
  opened by keyboard.
- `opencode_reads_and_stores_artifacts_through_this_broker_with_a_real_model`
  (`orbit-worker`, ignored by default, spends model credits): one run; see
  [the runtime contract](../architecture/runtime-contract.md). The harness's own
  events held the whole artifact that was read and the content that was stored,
  as "Where content is recorded" says; the broker's events and audit rows held
  neither.
- `a_step_is_handed_references_and_reads_only_what_was_handed_to_it`
  (`orbit-api`): a step without its artifact is not routed on; a failed step hands
  on nothing; references without content in the next input, read back by the
  worker's own reader; a join; a loop's second round; and the refused reads: an
  unknown id, another run, the step's own, a parallel branch, two steps back, an
  earlier round, a revoked artifact, a step asked to stop, an execution that is
  not a step, another organization's worker.
- `a_team_declares_artifacts_by_name_and_kind` (`orbit-api`): what a node may
  declare.
- `cargo test -p orbit-worker artifact`: which tools a step is served and that the
  policy check knows them only from the ORBIT server; a store sent again after a
  lost answer; refusals before anything is sent; the notice before the content;
  no content in the broker's events or audit rows.

- `cargo test -p orbit-contracts --test artifact`: an example of every kind; one
  digest for one content however it is written; 12 refusals, each a file; a
  request that names a producer is refused; names.
- `a_step_stores_typed_artifacts_bound_to_what_produced_them` (`orbit-api`):
  provenance of a workflow step; repeat; taken name; malformed, oversized and
  unknown content; another organization's worker; both limits; an execution
  asked to stop and one that ended; two parallel steps with the same name; a
  user who may not see the execution (404 on every route); revocation and a
  revoked name; the database refusing changes; deletion with the organization.
- `an_artifact_of_contract_work_is_bound_to_the_work_and_its_attempt`: an
  agent's run, and a step of a team's run, whose attempt is the one its run
  carries.

Controlled integration only: a worker's calls made by hand, PostgreSQL in a
container. No harness, no real workspace.
