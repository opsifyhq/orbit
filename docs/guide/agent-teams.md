# Agent Teams

An Agent Team coordinates several agents for one outcome. Teams have three modes:

| On screen | Mode in the API | How it runs |
|---|---|---|
| **One after another** (default) | `pipeline` | Every agent is a separate ORBIT execution, chained in order |
| **One lead with helpers** | `native` | The first agent runs once and the others become its helpers (harness-native subagents). OpenCode only |
| **Steps you draw** | `workflow` | Steps joined by lines: branch on a result, run steps side by side, loop until the work is right. See [Workflows](#workflows) |

Team Studio asks **Does this team work on code?** before it asks for a repository. Answer
No for a team that does general work.

## Definition

- An ordered list of agents. The first agent is the primary agent; in the run page it is
  marked "Primary". Each step can have an optional model override, and the team can have
  a team-level model override. Outside a [workflow](#workflows), a step has no
  instructions of its own: each agent's own instructions define its role, and the team's
  shared instructions go to every step.
- Shared instructions (the goal), skills, connections and worker variable sets
- `harness` for the team's steps, `timeoutSeconds` per step (when empty, each step uses its
  agent's own timeout, but at least one hour), and an optional `workerProfileId` with
  `autoLaunch` for automatic worker launch
- Optional **work source**: GitHub or GitLab provider, connection, labels, claim, done and
  failed labels, `maxItems` (1-100, the issues one poll may queue), `maxAttempts` (1-10),
  `pollSeconds` (60 by default, at least 5) and `autoRun`. Issues are queued oldest first. GitHub needs `repository` (owner/repo); GitLab needs a
  `project` or a `groupId`. An issue needs every label listed to be picked up.
  A GitLab `boardId` is refused while the source is enabled: see
  [GitLab work sources](#gitlab-work-sources).
  `autoRun` starts claimed items as the team's owner, so the team needs an owner who can
  use its agents and connections. While the license's daily limit or an agent's hourly
  quota is reached, or no harness is available, the items stay in the queue, the work
  source shows why and each later poll tries again.
  An item whose claim at the work source is not confirmed cannot start. The queue says
  why and offers **Check again**, **Confirm claim** and **Cancel item**.
  Cancelling an item that has not run takes the claim label off the issue again when
  ORBIT put it there. When it cannot, the label stays and the queue says why.
  Cancelling an item whose run already started depends on the team's completion
  policy. With a policy, an attempt that wrote to the code host keeps the issue
  until you resolve it ([Recover a queue item](#recover-a-queue-item)). Without a
  policy ORBIT has no record of what the run wrote: the issue is free for another
  team at once, and whether the cancelled run left a branch or a pull request is
  for you to check.

`native` mode runs on OpenCode; use `pipeline` mode for Pi and other harnesses. The API
and Team Studio both refuse a native team whose harness is set to anything else. Without a
team harness, a primary agent's legacy `spec.harness` (from an older version) must be
OpenCode.

### Helper connectors in a native team

Native teams run one execution, but each agent can use its own connectors when the team
sets `nativeSubagentConnections: true` (Team Studio: **Give helper agents their own
connectors**). Bind the connection on each helper agent (Agent Studio → Connectors and
skills). When more than one agent in the team binds the same connector type, every such
binding needs a unique `alias`; tool names carry it (`kubernetes_prod_pods_list`,
`kubernetes_staging_pods_list`). The primary agent sees its own bindings and shared team
connections; each helper sees its own bindings and shared team connections, and ORBIT tells
OpenCode to deny every other connector tool in that execution. A team-wide connection cannot reuse
a connector type an agent already binds. Without the opt-in, a helper agent that binds
connectors is refused instead of silently ignoring them (#982, ADR 0033).

> **Warning:** do not rely on this split alone to keep a helper away from a sensitive
> connection. It has not been verified with the OpenCode version in the worker images
> (2.3.0), only that a newer one (2.4.3) loads the rules. Any agent in the team may be able
> to use every connection bound in it, within that connection's capabilities, the team's
> autonomy and your approval rules. Put agents that must stay apart in a `pipeline` team,
> where each step is an execution of its own.

## Scheduled runs

A team can have **schedule** triggers, like an agent. Choose the team's **Triggers**
section, add a schedule (cron plus optional timezone) and optionally a task. When it
fires, ORBIT starts a normal team run with that task or the team's configured goal.
The cron expression has five fields, as for agents ([Triggers](agents.md#triggers)); a
team schedule saved earlier with a seconds field runs at most once a minute until it is
edited.

- A team with a live run skips that tick instead of stacking overlapping runs.
- A tick is also skipped when the harness is not available, the hourly quota of the first
  step's agent is used up or the license's daily limit is reached. A skipped tick does not
  count as a failure, so the schedule stays on.
- The scheduler evaluates the team owner's current access to the team, its step agents,
  connections and providers before starting the run.
- Team triggers are schedule-only today. Webhook and event delivery is a separate slice.
- Trigger rows are managed with the team definition: removing a schedule and saving the
  team removes it.

## Workflows

A workflow is a team whose agents are arranged as a graph instead of a line. Choose
**Steps you draw** in Team Studio's **Agents** section.

- A **step** runs one agent as a normal execution. It has a name, an agent, optional
  instructions for this step only, and optional **outcomes**. The same agent can be used
  in several steps.
- A **line** connects two steps and says when the work is handed on: when the step
  **succeeds**, when it **fails**, **always**, or when it reports a certain **outcome**.
- A line from **Start** marks a step that begins the run. Several steps can.

| You want | Draw it like this |
|---|---|
| One step after another | A line "when it succeeds" from each step to the next |
| A branch | Give the step outcomes (`pass`, `fail`) and draw one line per outcome |
| Parallel work | Two lines from one step that both match; both targets start together |
| A join | Draw lines from each branch to the same step; it waits until no earlier step is still working, then receives all their results |
| A loop | Draw a line back to an earlier step, for example `fix` → `test` |
| A fallback | A line "when it fails" to a step that cleans up or reports |

**Outcomes.** An agent that runs a failing test suite still finishes its run
successfully, so "succeeded" cannot mean "the tests passed". A step with outcomes is
told to end its answer with a line `OUTCOME: <label>`, and ORBIT reads that line to
choose the next step. ORBIT takes the last such line that names a listed outcome (by the
whole label or its first word, so `OUTCOME: pass (2 warnings)` counts as `pass`); a later
line such as `Outcome: see the notes above` does not hide it. If no line names one of the
listed outcomes, the step cannot be routed.

**When a step reports no outcome.** If a line "when it fails" or "always" leaves the
step, that line handles it as a failed step. Otherwise the run does not fail: the
step shows **Needs attention** and the run waits for you, because the agent already
did its work and a rerun might do it twice. On the run page you can:

- **Choose outcome**: pick one of the step's outcomes. The run continues as if the
  step had reported it. Not offered for a step that hands on data.
- **Run again**: the agent does the step's work once more. It counts against the
  step's limit of runs.

Both are recorded in the audit log with your name. You need to be allowed to run the
team. If nobody decides within 24 hours the step fails and the run fails with it.
While a run waits, a schedule of the same team does not start another run.

The worker also serves such a step the tool `report_outcome`, through the same ORBIT
tool server that carries connector tools. The tool offers exactly the step's outcomes,
so a label cannot be misspelled, and the first report stands. A report through the
tool wins over a line in the answer. This path is tested against the worker's broker
and the API, and a real OpenCode 2.4.2 agent has reported through the tool with three
models (#610, see `docs/architecture/runtime-contract.md`). That run used a stand-in
control plane, not a whole team run. A real Pi or Claude Code agent has not been
recorded yet, so keep the line for those. The run page's API shows how each
outcome was obtained (`reportedVia`: `tool` or `text`). A report only chooses the next
step. It is the agent's statement and never proof that a change was delivered; that is
decided by the delivery result of the run.

**Limits.** A step on a loop runs at most 3 times in one run unless you set another
limit (1 to 10) on the step. When a step would run more often, the run fails and says
which step reached its limit; the run page marks that step on the graph. A run creates
at most 100 steps, and a workflow has at most 30 steps.

**When a run ends.** It succeeds when nothing is running and nothing is waiting; its
result is the output of the step or steps that finished last. It fails when a step fails
and no line "when it fails" or "always" leaves that step; steps that are still working
are then stopped. A step whose worker was lost (stopped by the runtime, or no longer
reporting) always fails the run, even with a line "when it fails": the lost worker may
have changed things, so nothing runs after it automatically.

**What a step receives.** The run's task, the team goal, its own instructions, and the
output of the step that handed over. After a join it receives the outputs of all of
them, by step name. The `OUTCOME:` line of a step is for ORBIT: the next step, and the
result of the run, get the answer without it.

**Handing on data.** A step can also hand the next step one small object with named
fields, such as a verdict with its findings or the branch it worked on. Declare its
shape on the step as `outputSchema` (through the API; the editor keeps it and has no
field for it yet):

```json
{
  "id": "review", "name": "Review", "agentId": "…", "outcomes": ["accept", "revise"],
  "outputSchema": {
    "type": "object",
    "properties": {
      "verdict": { "type": "string", "enum": ["accept", "revise"] },
      "findings": { "type": "array", "items": { "type": "string" }, "maxItems": 5 }
    },
    "required": ["verdict", "findings"]
  }
}
```

- The step needs at least one outcome: the object is reported with the outcome,
  through the `report_outcome` tool. ORBIT checks it against the shape and tells the
  agent what is wrong, so it can correct the call.
- The next step finds it as `previousData` in its input. After a join that is one
  object per step, by step name.
- A step that finishes without the object is not routed on, with a reason that says
  so: it fails where a line handles its failure, and otherwise needs attention (see
  "When a step reports no outcome"), where it can only be run again. That includes
  a harness that is not served the ORBIT tools, where running it again cannot help:
  the `OUTCOME:` line cannot carry an object.
- The shape is a small part of JSON Schema: strings (with `enum`, `maxLength`),
  integers and numbers (`minimum`, `maximum`), booleans, lists of those, and one
  object inside the object. Anything else is refused when you save the team. The
  object is at most 8 KiB; larger material belongs in a repository or an artifact.
- The object is what the agent said. ORBIT checks its shape, not whether it is true,
  and does not redact it: do not ask for secrets in it. See
  [ADR 0027](../decisions/0027-step-data-handoff.md).

### Artifacts between steps

A step can also store **typed artifacts** for the steps after it: larger than the
object above (up to 256 KiB each), of a fixed kind, and kept with a record of which
step made them. Declare them on the step, through the API (the editor keeps them but
has no field for them yet):

```json
{ "id": "survey", "name": "Survey", "agentId": "…",
  "artifacts": [{ "name": "inventory", "kind": "inventory" }] }
```

- The kinds are `finding_set`, `inventory`, `report`, `plan` and
  `verification_result`. A step declares at most four, each under its own name.
- The agent stores one by calling the ORBIT tool `store_artifact` with the name and
  the content. ORBIT checks the content against the kind and refuses what does not
  fit, with a reason the agent can act on.
- The next step gets **references**, not content: `previousArtifacts` in its input
  lists id, name, kind, size and digest. After a join that is one list per step, by
  step name. It reads one by calling `read_artifact` with the id.
- A step reads only what the steps directly before it handed over, in this run and
  this try. Not a parallel branch's artifact, not one from further back, not one
  from an earlier loop round, and not one that was revoked.
- What a step reads is another agent's output. The tool says so before the
  content, and ORBIT does not check that the content is true or safe to act on.
- A step that finishes without the artifacts it declares is not routed on, like a
  step without its data: it fails where a line handles its failure and otherwise
  needs attention, where it can only be run again. That includes the mock harness
  and any harness that is not served the ORBIT tools.

To read what a step stored, open its execution: see
[Executions](executions.md#follow-and-read-one-execution).

See [ADR 0029](../decisions/0029-typed-artifacts.md) for what is and is not
guaranteed, and for the order to upgrade in.

Parallel steps are separate executions on separate workers, so they do not share files.
Let them push to branches, and let the joining step combine the branches.

**The editor.** The **Canvas** shows the graph. Each step is a card with its **input**
on the left and its **outputs** on the right: one dot per outcome, and "done", "failed"
and "always" where a line uses them (the selected step offers the others under its
card). A line has
the colour of the output it leaves: green for done, red for failed, grey for always and
one colour per outcome, so a branch can be followed by eye. A dot is filled when a line
leaves it and hollow when nothing follows.

- Drag from an output to another step to connect them; the line gets that output's
  condition. Let go over empty canvas to add a new step there.
- Select a step or a line to edit it in the panel; Backspace removes it. Each step
  lists its **Inputs** (the start of a run, and the steps it follows) and its
  **Outputs** (what happens next), and both can be changed from either end.
- The steps are **arranged for you** after every change. Drag a step to place them
  yourself; **Tidy up** hands the arrangement back. Cmd/Ctrl-click adds steps to the
  selection so several can be dragged at once. Steps you placed are moved apart when
  their cards would lie on top of each other.
- **Undo** and **Redo** (Ctrl+Z, Ctrl+Shift+Z) step through your changes.
- **Full screen** gives the canvas the whole window, with the panel beside it and the
  mouse wheel zooming.
- **Add step** continues from the selected step (or from the end of the line) and
  follows the next outcome that has no line yet. A step can also repeat itself: choose
  "This step again" as the next step.

Saving a workflow with a problem opens the step that has it. **List** shows the same
steps as a form, with the same inputs and outputs, and is the default on a phone.
**Examples** inserts a ready-made workflow (review loop, parallel work, test before
deploy) to adapt. The run page draws the graph with the state of every
step and the lines the run followed; select a step there to find its row in the list.
When a run is cancelled, or fails while other branches are still working, those steps
are shown as stopped.

**Trying a workflow without a model.** Agents on the mock harness follow the outcome
instruction too: a step with outcomes reports the first one listed. To steer it, put
`[outcome:changes,approved]` in the run's task: the first label is reported the first
time a step runs, the second the next time, and so on. A task that contains `fail`
makes every mock step fail, and `slow` makes each take about 25 seconds.

In the API a workflow team is created with `mode: "workflow"` and a `workflow` object
with `nodes` and `edges`; `steps` can be left out. A run uses the graph it started with,
so editing the team does not change a run that is in flight.

## Queue and dispatcher

The API background dispatcher polls enabled work sources under a per-team advisory lock:

```text
list matching issues → skip items already queued → claim label → insert queue item
→ optionally start the run → release lock
```

Queue items are deduplicated by `(team_id, external_key)`, so two API replicas cannot
double-dispatch. Manual add, run one, retry, requeue and cancel are available in the UI and API
(`/api/v1/agent-teams/{id}/queue`); "run pending" in the UI starts the pending items one
after another. On success the issue gets a comment
with PR/MR links and the done label; failures apply the failed label or release the claim.

An issue has one owner in your organization. Two teams that reach the same repository,
also through different connections, never both take it: the first to queue it owns it
until its item is finished or cancelled. ORBIT adds and removes its own labels by name
and leaves every other label on the issue alone. Other organizations and other ORBIT
installations are not coordinated with yours. An issue that already carries the claim
label and that none of your teams holds is skipped, and the team page says so; remove
the label on the issue if nobody is working on it. Details:
[Source claims](../architecture/agent-teams.md#source-claims).

### GitLab work sources

A GitLab source reads the open issues of one `project` (its full path, such as
`group/subgroup/project`) or of a `groupId` (every project below that group, nested
groups included). Issues are told apart by project and number, so the same number in two
projects of a group is two queue items, and each label change goes to the issue's own
project. Claims change labels by name and leave the issue's other labels alone.

Limits to know:

- **No board selection.** The issue list cannot be narrowed to a board, so a source
  with a `boardId` would take issues outside it. Saving an enabled source with a
  `boardId` is refused, and a team stored with one is not polled until the board is
  removed; the team page says why. Select issues with labels instead.
- **Use the project path, not its number.** A project given by its numeric id works, but
  its items are named after that id (`42#7`). The same issue reached through a group
  source is named after its path, so the two show under different names in the queue.
  Only one team can own the issue either way: ownership follows the project's id.
- **A record without a project is skipped.** If GitLab returns an issue that does not
  name its project, it is left alone and the poll note counts it.
- **Tested mostly against a stand-in.** The behaviour above is tested with the real
  dispatcher and PostgreSQL against a stand-in for the GitLab API (#699). Paging and
  competing claims were also seen once against a live GitLab CE 19.6.4
  ([record](../development/provider-conformance.md#live-project-qualification-762-701)).

## Multi-repository workspace

A team can define `repositories[]` with `repository` (owner/repo), `connectionId`, `path`,
`primary` and `branch`.
Repositories are checked out sequentially (paths are validated against traversal), the
prompt gets a manifest, and git tools accept a `repository` argument. Multi-repo runs
operate on the worker workspace, not the control plane.

## Execution and limits

Team runs are executions (and count against the license's executions/day limit) and use
the same worker setups, skills, tool policy and approvals as single agents.

Start a run with `POST /api/v1/agent-teams/{team_id}/runs` (body `task`, `payload`,
`autoApprove`, `harness` and `idempotencyKey`). `harness` overrides the team's harness for
that run; `harnessOverride` is still accepted as an alias. `GET /api/v1/agent-teams/{team_id}/runs`
lists the runs of one team, and `GET /api/v1/team-runs` lists runs across teams.

## Ownership and visibility

Agent Teams are shareable resources (separate from access teams). They carry
`ownerUserId`, `ownerTeamId` and `visibility` (`private | team | org`). Team lists, team
runs and run detail are filtered by the owning team. Starting a run requires
`executions:create` and **use** of the team, its step agents (with the connections and
provider their specs name), the team's connections and its skills; view alone is not
enough. Saving a team that names a model provider for the first time requires **use** of that
provider, as saving an agent does. Creating, updating and deleting a team requires the
`settings:write` permission (owners, or a custom role that has it) as well as manage access;
Admin and Operator roles do not have `settings:write` ([roles](rbac.md)).

## Team connections and worker variable sets

A team can attach `connectionIds` and `envMappingIds` directly in the Agent Team editor.
Attaching one takes **use** access to it, as a run with it does: seeing it is not enough
(`you cannot use connection '…'`). What a team already has stays when somebody without
that access edits the rest of the team.
Team connections are validated against visibility and merged into every step's grant set
(capabilities come from the connection scopes, or read-only manifest defaults). Team
worker variable sets are resolved into the execution environment for every step. This
avoids duplicating the same GitLab/cloud integration on each step agent. A team
connection's credential stays in the broker, which fetches it for each tool call, with two
exceptions that put it in the harness environment: a worker variable set that names the
connection, and a worker setup with `allowGh` or `allowGlab`, which injects a GitHub or
GitLab token from a connection that reaches the run ([CLI tools](cli-tools.md)).

## Team autonomy

A team can either follow each agent's own autonomy (`follow_primary`, the default)
or declare one fixed level for the whole run. The fixed policy applies to every pipeline
step and, for native teams, to the primary and all subagents.

A native team that follows its agents runs at the first agent's autonomy. A helper whose
own autonomy is stricter keeps it: every call it makes, with its own tools and with
connector tools, is decided with the stricter of its own level and approval mode and the
first agent's (#1023). Under a first agent at level 4, a helper at level 1 cannot write
and a helper at level 3 waits for an approval. A helper never gets more than the first
agent, and a helper cannot start a helper. To let a stricter helper do more, raise that
agent's own level or give the team a fixed level, which is recorded as an elevation as
described below.

The level limits what the helper itself does. It does not limit what the first agent
does with the helper's answer, and all agents of a native team work in one workspace. Put
agents that must stay apart in a `pipeline` team, where each step is an execution of its
own.

A fixed policy is an explicit **elevation** over a step agent when it is less strict than
the agent's own policy, by level **or** by approval mode. "Less strict" follows what the
platform enforces: a higher level, or a policy that lets some write or side effect through
with less human involvement (deny, then approval, then allow). For example, a fixed
level 4 with approval mode `auto` over an agent at level 4 with `always` removes every
approval, so it is an elevation, while level 4 with `always` (or with no team approval
mode, which keeps each agent's own) is not. Approval modes make no difference below
level 4, where writes are denied (L1, L2) or always need approval (L3).

An elevation requires manage access to that agent and is written to the audit log as
`team.autonomy_elevated`, with the agent's level and approval mode at that moment. The
team stores that baseline per agent (`autonomy.elevations`, recomputed by the server on
every save; values sent by a client are ignored). Lowering autonomy never needs extra
access. If an agent cannot be read while the team is saved, the save fails.

The run stores a snapshot of the team policy, but every step is checked against its
agent's **current** policy when the step starts. A team never runs an agent less strictly
than that, unless an authorised elevation still holds: the agent is no stricter than the
recorded baseline, and the team without an approval mode of its own does not get a looser
one from the agent than it had then. If the agent owner made the agent stricter after the team was saved
(for example lowered it from L4 to L1 after an incident), or the team has no recorded
elevation for it (teams saved before this check existed), the step runs with the stricter of the
two policies. The execution input then carries `teamAutonomyClamped` and the execution log
a warning. Saving the team again by someone who can manage the agent authorises the
elevation again. For a native team the check covers the primary and every subagent, and
the primary execution runs with the strictest result, because subagents inherit it. That
also holds for the approval mode when the team fixes only a level: if one of the agents has
`Always`, the whole run has it, and an approval override given at the start does not change
that.

## Auto-approve

Starting a run with `autoApprove: true` requires the `approvals:decide` permission;
without it the API returns 403. The checkbox is "Auto-approve writes for this run" in
the "Run <team>" dialog, shown only to people who can decide approvals and only when the
team's autonomy is not fixed. [Start work](start-work.md) does not offer the option. The API marks each step execution with a server-set
`approvalOverride: "auto"`. The worker applies it only to step agents whose own autonomy
level is Prepare (L3) or higher, and only by switching the approval mode to `Auto`. It
never raises the level: Observe (L1) and Recommend (L2) agents still deny every write. At
L3 `Auto` mode still requires approval for writes (only L4 runs them unattended), so in
practice the override lifts `Always` and `Writes` approval modes on L4 agents. A fixed
team autonomy is applied after this override and therefore wins. The legacy numeric
`autonomyOverride` is ignored.

## Reruns

Rerunning a single step of a team run (pipeline or workflow) is refused with 409 ("this execution is a team step
and cannot be rerun on its own"). The execution page shows "Open team run" instead of
"Run again". Use **Run again** on the team run page to repeat the whole run: ORBIT creates
a fresh run from the original task, payload and definition snapshot. The original run must
be terminal; an active run returns 409. Over the API this is
`POST /api/v1/team-runs/{run_id}/rerun`; send an `Idempotency-Key` header to repeat the
request safely when its answer was lost. `autoApprove` is only carried over when the caller
may decide approvals. A run that wrote to GitHub under a completion policy without
completing is refused; recover its queue item first.

## Screens

- **Agent teams** lists teams with search, a status filter and bulk access, and has
  **Import** and **New agent team**. **Team runs** (`/agent-teams/runs`) lists runs; see
  [Executions](executions.md#team-runs).
- A team page shows Agents, Goal, Latest run, Repository and work, Readiness (for a
  GitHub or GitLab work source; see [Readiness](#readiness)), Worker and limits and
  skills shared with every agent, and an **In the queue** card. An agent that may change
  something through its connections is marked **Can change data** or **Can publish or
  send**, the words its connection page uses. At Observe and Recommend an agent may not, so
  it has no mark. In a team of steps you draw, **Steps as text** says it.
- In the queue, **Add to queue** takes one item per line: `key` or `key|repository`.
  Items with the same key are added once. A pending item has **Run**; **Run N pending**
  starts all pending items. Failed or cancelled items offer **Retry**, **Requeue** and
  **Runs and recovery** in their "More actions" menu, and a pending or running item
  offers **Cancel item**. An item held after a write to GitHub or GitLab shows **Recover**
  instead; see [Recover a queue item](#recover-a-queue-item). **Open run** goes
  to the team run of an item.
- Team Studio (`/agent-teams/new`, `/agent-teams/<id>/edit`) asks before you leave with
  unsaved changes.

## Readiness

A team with a GitHub or GitLab work source shows a **Readiness** card. It answers,
before any work starts, whether work can start and what to change when it cannot.
It asks the code host one question with the connection's credential, reads only, and
looks again every minute and when you choose **Check again**.

| Line | What it says |
| --- | --- |
| Badge | **Ready**: work starts and its result can be verified. **Starts, not verified**: work starts, and this ORBIT version cannot verify the result on that code host yet (GitLab, except [one setup](#the-gitlab-setup-that-can-be-verified)). **Not verified**: no completion policy. **Setup needed**: something below keeps work from starting. |
| Instance | The host the connection's `baseUrl` names. A GitLab completion policy is not started on a connection without one. |
| Reads, Connection allows | The repository, project or group of the source, and the connection's allow-list. |
| Access | What the code host reports for the credential, and whether that is enough: read access for a read-only policy, push (GitHub) or Developer (GitLab) for a change. **Refused** means the code host no longer accepts the token. |
| Profile | **Issue read** for a read-only policy: the agent is offered reads only. **Supervised change** otherwise: writes go through the broker, under policy and approvals, and each is recorded. |
| Required checks | Each check and the tool it starts on the worker. |
| What the first agent may do | What the broker would decide for reading the issue, pushing and opening a change request. |
| Workers | Each worker, whether it may take the work, and what to change when it may not. A worker for another harness, one whose setup is turned off or does not serve the team's first agent, and one started for a single run do not count. |

A team with `autoLaunch` starts a worker for each step from its worker setup, so it needs
no worker online. It does need a worker launcher, and a setup that is turned on and runs
the harness of the first step.

Work under a completion policy is taken only by a worker that keeps the code host's
credential out of the agent's reach. A worker says so itself, after looking for a
token in its environment and for a netrc file, stored Git credentials, an SSH key or
a `gh` or `glab` login in its home directory. A worker that found one, an older
worker, a worker that keeps long-running harness instances
(`ORBIT_WORKER_INSTANCES`), and a worker whose profile gives `gh` or `glab` a token
do not take the work;
it stays queued and the run says why. Workers started from the worker images with no
extra credentials qualify. A worker run by hand from a developer's home directory
usually does not.

A team worker variable set that sets a token variable for the code host (`GH_TOKEN`,
`GITHUB_TOKEN`, `GITLAB_TOKEN` and their variants), or any variable that carries the
credential of a connection of that code host (the run's own or another one of the
organization), refuses the run with the variable's name. Remove the
variable or the completion policy.

What this does not cover is in
[ADR 0020](../decisions/0020-shared-delivery-contracts.md#broker-only-access-703): it
is not a sandbox, and it has been exercised against stand-ins, not a live GitHub or
GitLab.

API: `GET /api/v1/agent-teams/{id}/readiness`.

## Completion policy on a GitLab work source

A GitLab work source can carry the same `completionPolicy` as a GitHub one (read-only, or a
tested change). Set it with **Result check** in the team form's work source, or over the API. When an item
starts, ORBIT reads the project from GitLab and freezes the project, issue, goal and
connection for that run. If the project cannot be read, lies outside the source or the
connection's allowlist, or the item names another project, the item does not start and
shows why.

ORBIT records every GitLab push and merge request of such a run before it is sent, with
the project's numeric id, the branch and the commit, and stores the result once GitLab
confirms it. When the run ends, ORBIT reads the project, the branch, its merge requests and
the issues the merge request would close from GitLab, by project id and without writing
anything, and compares them with those records. The run page shows each requirement with
what was found, and `GET /api/v1/team-runs/<id>/delivery` returns the comparison;
`POST …/delivery/verify` reads GitLab again.

- The issue counts as linked only if GitLab lists it for the merge request
  (`Closes #<n>` in the description or a commit), the merge request targets the project's
  default branch and the project closes referenced issues automatically.
- An answer ORBIT cannot read (no access, no credential on the connection, an outage, a
  merge in progress) is not treated as an absence. The result shows **Pending** while ORBIT
  reads again a few times; after that the run is decided on what is known.
- A write whose answer was lost stays "unconfirmed" and the run writes nothing more.
  ORBIT then looks for the merge request it left on GitLab.

The delivery result is still **Not verified**, also when every requirement is met: ORBIT
does not claim a verified completion on GitLab, except for
[one setup](#the-gitlab-setup-that-can-be-verified). The issue gets the failed label, not the done label, and the item
is closed as failed. Look at the issue, the branch and its merge requests yourself. Such a
run is never started again automatically: once it wrote, its item is held, and Run, Retry
and Requeue are refused until you resolve or close the attempt; see
[Recover a queue item](#recover-a-queue-item). Upgrade the API and the workers together:
an older worker writes without these records.

Upgrade the API first, then replace the workers. A worker from an older build is
refused work under a completion policy when the newer one tests more than it did
(since the keychain test, #703): such runs stay queued, nothing fails, and the first
worker of the new build takes them. Meanwhile the queued run says that the online
workers were built before this ORBIT version, and the Readiness card tells you which
worker to replace.

With a tested-change goal the worker runs the policy's required checks in its checkout of
the project, after the agent finishes and, with `workSource.checkBaseline`, also before it
starts. Each result is recorded for that run, project and commit and is returned with the
run's delivery evidence over the API. A result counts for the commit GitLab confirmed as
pushed, and for no other. These are checks the worker ran, not GitLab CI: ORBIT never reads
pipelines, jobs or commit statuses. The worker image must contain Git,
the runtime of each check (`node`, `python3` or `cargo`) and the project's test
dependencies, because nothing is installed or downloaded when a check runs; the agent needs
a GitLab connector binding with `repo.checkout`, and a harness with the tool broker. See
[worker prerequisites](../decisions/0019-github-completion.md#worker-prerequisites).

### The GitLab setup that can be verified

ORBIT can verify the delivery in one GitLab setup, which was
[tested against a live instance](../development/provider-conformance.md#live-project-qualification-762-701).
You turn it on yourself: set `"deliveryProfile": "gitlab-ce-19.6.4-project-v1"` in the
connection's configuration (**Advanced** on the connection's form, or the API). It applies only when all of this
is true:

- The instance is GitLab Community Edition, version 19.6.4 exactly, and the connection has
  its `baseUrl`.
- The work source names one `project` by its path, not a group. If the connection has
  `allowedProjects`, the project is in it.
- The project is private and not archived, its default branch is `main`, and issues, merge
  requests and the automatic closing of referenced issues are on.
- The connection's token has exactly the Developer role on the project itself (not a higher
  one), and no access through a group.
- The completion policy is a tested change with target `main`, branch prefix `orbit/` and only
  the check `node-test-v1`.

ORBIT asks GitLab when a run starts and again before it verifies the result. If something
differs, the result is **Not verified**. A run that started before you set the profile never
gets it.

## Recover a queue item

When a run under a completion policy wrote to GitHub or GitLab and did not complete, its queue
item shows "Cannot start: the last attempt wrote to GitHub and needs your decision" (or
GitLab) and a **Recover** button. The hold begins with the run's first write, before its
result is known, and lifts by itself when the delivery completes. While the run is still
going the item is an ordinary running item and keeps **Cancel item**. Run, Retry, Requeue
and Run again are refused for a held item, over the API as well, until you resolve that
attempt. The view uses the words of the item's own code host throughout. Runs without a
completion policy are not held; inspect the remote yourself before retrying those.

**Recover** opens what ORBIT recorded (the attempt, the last confirmed write, writes without
an answer, the commit pushed) beside what the code host holds (branch head, pull or merge
requests of the branch open and closed, the comparison and the issue update). **Read GitHub
again** (or GitLab) refreshes it and changes nothing. When the last read failed, the branch
and the list say "Not known", never "none". Only the actions that apply are offered; the
others are listed with the reason.

| Action | Use it when | What it does |
| --- | --- | --- |
| **Accept the pull request** | The attempt's pull request exists and is the work | Reads GitHub; if the authorized commit, its required checks, the pull request and its issue link all hold, the item becomes succeeded and the issue gets the done label and comment. Starts no run |
| **Confirm nothing exists** | The write never arrived, or you closed the pull request and deleted the branch | Reads GitHub; if the branch is gone and no pull request of it is open or merged, records that. Retry, Requeue and Run apply again |
| **Close the attempt** | You dealt with what the attempt left yourself, or ORBIT cannot read the code host for it | Records your reason and what the code host showed, if it could be read. ORBIT verifies nothing and writes nothing, and the item does not start again. Needs manage access to the team |
| **Update issue** | Only the issue's comment or labels are missing | Writes those. Starts no run and uses no attempt |
| **Retry** | You want a new attempt and attempts are left | Queues attempt N of the maximum. The new run pushes and opens its own pull request and asks for its own approvals |
| **Requeue** | Same, without counting an attempt | Queues the item again; the attempt count is unchanged |

Each resolution needs a reason and is stored with your name, the time and what GitHub
showed. An attempt can be resolved once, and its evidence stays with it when a new attempt
starts. If a refusal names what GitHub holds (an open pull request, a branch, a missing
issue link), fix that on GitHub and submit again.

On GitLab, **Accept the merge request** is listed but not available, because ORBIT cannot
verify the delivery, so every run that wrote ends held. The exception is
[one setup](#the-gitlab-setup-that-can-be-verified). Look at the merge
request yourself. If it is the work, merge or keep it and **Close the attempt**; if it is
not, close it, delete the branch and **Confirm nothing exists**, then Retry.

A closed attempt shows "Cannot start: an operator closed the last attempt without a
verification" and a **Closure** button. It starts nothing. The only thing that changes
this is **Confirm nothing exists**, once the code host shows that the branch is gone and
no pull or merge request of it is open or merged; the closure stays on record beside it.
An attempt whose worker recorded nothing about an approved write ("Approved without a
record") can only be closed: ORBIT does not know what to look for.

- A pull request of a run whose agent process failed cannot be accepted: its checks did not
  run. Close it, delete the branch and confirm that nothing exists.
- After an API restart, reopen Approvals. The worker reconnects to the same decision until its deadline or retry budget runs out. Changed arguments require a new decision.
- After worker loss, wait for the heartbeat reaper, then open **Recover**. Do not force push over existing work.
- If the connection the run used was deleted, or its owner lost access to it, the code host cannot be read for that attempt. The view says so; nothing can be accepted or confirmed absent, and only **Close the attempt** applies. Keep the connection until its held items are resolved.

Over the API: `GET /api/v1/agent-teams/{team_id}/queue/{item_id}/recovery`,
`POST …/recovery/refresh` and `POST …/recovery/resolve` with
`{"kind": "reconciled" | "absence" | "closed", "reason": "…"}`.

Run `./scripts/review/test.sh` after the [browser test setup](../development/ui-test-plan.md).
The recovery pass starts queue items through the API with retry capacity, uses a
local Git HTTP remote and counts PR requests. It drops a response after recording
creation and ages the lost worker heartbeat to trigger normal reconciliation.
The hold pass runs policy items in a checkout with a real required check, loses an
answer or a request, and recovers in the browser and through the API.
`scripts/review/gitlab-recovery.cjs` does the same against a GitLab stand-in: a lost
merge request answer, a partly readable project, an API restart, two operators, a
closure and a verified absence.
The live label poll and a real GitHub write still need separate verification.
