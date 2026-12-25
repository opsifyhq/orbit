# 0027 — Typed data between workflow steps

Status: accepted (#610). Extends [ADR 0015](0015-team-workflows.md) (workflow steps,
outcomes and the `report_outcome` tool).

## Context

A workflow step hands its answer to the next step as text. A step that needs one
fact from the step before it (an issue number, a branch, a verdict with findings)
has to find it in prose, and nothing says whether it is there. #610 asks for a small
typed object beside the outcome.

The shape of that object is written by whoever edits the team. It is then evaluated
in two places that must not be slowed down or steered by it: the control plane, when
a report arrives, and the worker's broker, before the report is sent. General JSON
Schema allows remote references, regular expressions and combinators whose cost
depends on the input. The workspace had no JSON Schema library, and ORBIT runs in
air-gapped sites.

## Decision

**A step may declare `outputSchema`, and ORBIT evaluates it itself.** No validator
dependency is added. The schema is a closed subset of JSON Schema
(`orbit_domain::step_data`):

| Allowed | Limits |
|---|---|
| Root `type: object` with `properties`, optional `required` | 1 to 32 properties; schema at most 4 KiB |
| `string` with `enum`, `maxLength` | at most 2000 characters; at most 32 enum values |
| `integer`, `number` with `minimum`, `maximum` | |
| `boolean` | |
| `array` of strings, numbers or booleans, with `maxItems` | at most 64 entries |
| One object inside the root, of the above | no deeper |
| `description` anywhere; `additionalProperties: false` | |

Every other keyword is **refused when the team is saved**, with the place and the
keyword. Nothing is ignored: a schema that saved is a schema that is enforced. A
property the schema does not name is always refused, so `additionalProperties` may
only be `false`, which is also what leaving it out means.

**The object travels with the outcome.** A step with `outputSchema` needs at least
one outcome. Its `report_outcome` tool takes `outcome` and `data`, and the tool's
input schema is the step's own. One report stores the label and the object in one
statement, or stores nothing:

- The broker checks the data first, so the agent is told at once what is wrong and
  can call again. The API checks it again against the schema of the step as the run
  froze it. That check is the one that counts.
- A refused report does not use up the step's one report.
- The same call sent again must carry the same data. The same call id with other
  data is another report and is refused: the first one stands.
- The reported object is at most 8 KiB. Anything larger is an artifact (#740), not a
  handoff.

**The next step receives it as input, named for what it is.** The object is
`previousData` in the step's input data: the object itself after one step, an object
keyed by step name after a join (`null` for a step that handed on none). The step's
instructions say that the platform checked the shape and that the content is the
previous agent's own statement.

**A step that finishes without its data is never routed on.** The `OUTCOME:` line
cannot carry an object. A step with `outputSchema` that names its outcome only in
its answer, or whose worker cannot serve the tool, is unrouted with a reason that
says so. Where a line handles the step's failure it counts as failed; otherwise it
waits for a person as `needs_attention` (ADR 0015, since #610), who can run it
again or cancel the run. Its outcome cannot be chosen: a chosen outcome has no
data. After 24 hours it fails. The next step is not handed nothing as if that were
what the step reported. This holds
once every API replica runs this version: see "Mixed versions".

## What the data is not

- **Not evidence.** Like the label, it is what the agent said. A delivery result
  (ADR 0019, 0020) and the evidence of a work contract (ADR 0023) come from the
  platform's own observations. #741 binds decisions to stored evidence; this object
  is not that.
- **Not in events or audit rows.** They carry its size and SHA-256 digest. The
  object itself is in the step's record and in the next step's input, visible to
  whoever may see the run (the run's API, and the control-plane MCP server, which
  reads the same endpoint with the caller's permissions).
- **Not a place for secrets.** Nothing redacts it. It is shown on the run and given
  to the next agent.

## Mixed versions

| Combination | What happens |
|---|---|
| New API starts the step, older worker runs it | The worker's tool has no `data`. The API refuses the report (`step_data_required`); the step is unrouted with the reason (failed, or waiting for a person: see above). Running it again cannot help until the worker is replaced. |
| Report with `data` reaches an older API replica | That replica refuses the unknown field. Nothing is stored. |
| Worker cannot check a schema (a later subset) | It serves the tool without `data`; as the first row. |
| Team saved by an older API | It drops `outputSchema` on save; the step hands on no data and nothing fails. |
| **An older API replica advances the run** | It does not know the field. It settles a step that named its outcome only in its answer as succeeded and starts the next step without `previousData`. **Not prevented.** |

No combination stores data that was not checked, and none hands the next step data
the step did not report. The last row is the gap: any API replica may advance a run,
and nothing holds a run with a data step back from an older one. The guarantee gate
of ADR 0026 decides which replica may serve a worker, not which one advances a run.
So the upgrade order is part of the feature: **bring every API replica to this
version before a team is saved with `outputSchema`**, and do not roll the API back
while such a team has runs.

A number that is whole and very large (1e16 and up) may come back from PostgreSQL in
another form than it was sent in. A repeated call that carries one can then read as
a different report and be refused; the first report still stands and still routes.

## Consequences

- A step that hands on data needs a harness that is served the ORBIT tools. With
  the mock harness and with a harness that hides the tool from the model, such a
  step never reports its data. Unless a line handles its failure it then waits up
  to 24 hours for a person, and running it again cannot succeed: cancel the run.
  Before #610's parked state it failed at once.
- The web editor has no field for `outputSchema` yet. It is set through the API,
  and the editor keeps it when a team is edited there.
- A schema that needs a keyword outside the subset cannot be declared. The subset
  can grow; each addition has to be evaluable in bounded time without the network.
- Tested with the store, the API (a whole workflow run with the mock control flow),
  the worker's broker, and a real OpenCode run against the broker with a stand-in
  control plane (`docs/architecture/runtime-contract.md`). A whole team run with a
  real harness, Pi and Claude Code are not recorded.
