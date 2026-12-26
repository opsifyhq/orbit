# 0015 — Agent Team workflows: a graph run by the control plane, routed by declared outcomes

Status: **Accepted** and implemented.
Date: 2026-11-23

## Context

Issue #9 asks for conditional branching, parallel work and retry loops inside an Agent
Team run, with a visual editor. Until now a team was either a `pipeline` (one execution
per agent, in order) or `native` (one OpenCode execution with subagents).

Facts that shaped the answer:

- A pipeline run is already a small state machine in `orbit-api`: a background loop
  takes a per-run lease, looks at the last step's execution and creates the next
  execution. Steps are ordinary executions, so workers, policy, approvals, licensing and
  history need no special case.
- `orbit-api` must not reason about the work (rule 2 in `AGENTS.md`). Whatever decides
  "tests passed, so deploy" cannot be a model call in the control plane.
- An execution that "succeeds" says nothing about what the agent found. An agent that
  runs a failing test suite still ends its run successfully.
- The web app had no canvas component and must stay usable on a phone (rule 8).

## Decision

- **A third team mode, `workflow`**, next to `pipeline` and `native`. The team
  definition gains `workflow: { nodes, edges }`. Existing teams are untouched; no data
  is migrated. For a workflow the API derives `steps` (each agent once) from the graph,
  so access checks, autonomy elevation, the queue and exports keep working unchanged.
- **Steps and lines.** A node (a *step*) runs one agent as a normal execution. An edge
  (a *line*) carries one condition: `always`, `success`, `failure` or `outcome` with a
  label. Lines that leave the reserved id `start` mark where a run begins. There are no
  other node types: no gateways, no timers, no script steps.
- **Outcomes are declared, reported and parsed; never inferred.** A step can list
  outcome labels such as `pass` and `fail`. The API adds an instruction to that step's
  system context: end the answer with `OUTCOME: <label>`. When the execution ends the
  API reads the last such line of the answer. A missing or unknown label makes the step
  *failed*, so a `failure` line (or the run failing) covers it (since #610 the step
  waits for a person where the run would have failed; see below). The control plane parses
  one line of text; it never judges the work.

  *Since #610* a step can report the label through the broker instead, with the tool
  `report_outcome`. The input schema lists the step's labels, the API checks the call
  against the run as it was frozen and stores the first one, and a stored report wins
  over the answer's line. The line is still read when nothing was reported that way,
  and the step records which of the two routed it (`reported_via`). Still declared,
  reported and never inferred: the control plane compares a label with a list. A
  report routes the workflow only; it is not evidence of a delivery (ADR 0019, 0020)
  or of a work contract (ADR 0023).

  A step can also hand one small typed object to the next step with that report:
  see [ADR 0027](0027-step-data-handoff.md).

  *Since #610* a step that succeeds without an outcome is no longer always failed.
  Its agent did its work and may have changed things, and failing the run invites a
  rerun that changes them twice. Where no line "when it fails" or "always" leaves
  the step, so that its failure would end the run, it is parked as
  `needs_attention` and the run waits:

  | Decision | What it does | Recorded as |
  |---|---|---|
  | Choose the outcome | The step succeeds with a label it declares; the run goes on as if it had reported it. Refused for a step that hands on data (ADR 0027): a chosen outcome has none. | `reportedVia: operator`; audit `team_run.step.outcome_chosen` with who and why |
  | Run it again | The parked step becomes `retried` and the planner starts the same workflow step once more from the same deliveries, with every check a step start has. It counts against the step's limit; at the limit the retry is refused. | audit `team_run.step.retried` |
  | Nothing, for 24 hours | The step fails with the reason it was parked for, and the run fails as it did before. | the step's error |

  Both decisions need `executions:create` and use of the team, and each is one
  conditional update: of two at once, one wins. Neither lands on a run that ended.
  A step whose failure a line handles is routed by that line, exactly as before.

  The run is live while it waits: a schedule of the same team skips its ticks and a
  queue item stays claimed. That is why the wait ends by itself.

  A chosen outcome is a person's statement, as a report is an agent's. It routes
  the workflow and is evidence of nothing outside it.

  *Mixed versions.* A control plane from before this state reads `needs_attention`
  and `retried` as failed. If such a replica advances the run it fails the run,
  which is what it did before; a decision on that run is then refused. If it
  advances a run just after a retry, it fails the run and stops the new step. Bring
  every API replica to this version before relying on the parked state.
- **One start rule instead of join types.** A finished step delivers on every matching
  line. A step with deliveries waiting starts when no step that is still running can
  reach it through the graph; it then takes everything that is waiting. This gives
  parallel branches (several lines match), joins that wait for every branch that is
  still alive, either/or branches that do not wait for the branch not taken, and loops,
  without the user choosing between "wait for all" and "wait for any".
- **Bounded loops.** Each step has `maxRuns` (default 3, at most 10) per run, and a run
  creates at most 100 steps. Reaching a limit fails the run with a message that names
  the step.
- **Failure handling.** A failed step with no matching line fails the run and the
  run's other executions are asked to stop. A `failure` or `always` line handles the
  failure and the run continues. A worker that the platform ended (lost heartbeat,
  eviction) still fails the whole run without a queue retry, as for pipelines.
- **State is the steps table.** `team_steps` gains `node_id`, `attempt`, `outcome` and
  `activated_by` (the deliveries a step took). The plan is a pure function of the
  definition snapshot on the run and those rows (`orbit_domain::workflow::plan`), so a
  crashed tick or a second replica simply plans again. A workflow step's execution is
  keyed `team:{run}:{step id}:{attempt}`, so a repeated start finds the same execution.
- **The rules live in `orbit-domain`**, without I/O, and are unit-tested there.
  `crates/orbit-api/src/team_workflow.rs` only records results and creates executions.
- **Editor: React Flow (`@xyflow/react`, MIT) for the canvas, plus a list view.** The
  canvas is the picture and takes drag gestures; a form panel edits the selected step or
  line; the list view offers the same fields without a canvas and is the default on
  phones. The library's attribution link stays visible.
- **Where it lives in the app.** Workflow is a choice in Team Studio's Agents section,
  not a new menu item: queues, work sources, runs, access and exports all belong to the
  team, and a second place to define "several agents working together" would split them.

## Consequences

- Pipelines and native teams run exactly as before; their code path is unchanged apart
  from sharing `start_step_with`.
- A workflow's parallel steps are separate executions on separate workers. They do not
  share a workspace; they meet again through their outputs and through the repository.
- Routing depends on agents following the outcome instruction. The step fails visibly
  when they do not, and the run page shows the reported outcome per step.
- Not included: waiting for a human at a step (approvals stay per tool call), timers,
  sub-workflows, and editing a workflow while a run is in flight (a run uses the graph it
  started with).
- The web bundle gains React Flow on the team edit, team and team-run pages.
