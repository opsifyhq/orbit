# Agents

An agent is a named helper that you set up once and then give tasks. It holds the
instructions, the model, the outside services it may reach and how far it may go without
asking. Open **Agents** in the sidebar (`/agents`). You need
`agents:write` to create or change an agent, and use access to run one.

ORBIT keeps every saved version of an agent. A worker does the actual work; the agent
itself contains no program.

## Create an agent

Open **Agents** and choose **New agent**. You get two ways to create one:

- **Guided setup** comes first. It asks a few plain questions and drafts the agent.
- **Set everything myself** opens **Agent Studio**, the full form.

### With Guided setup

1. Under **Start from**, pick a starting point or **Something else**:

   | Starting point | What the draft gets |
   |---|---|
   | **Read-only assistant** | Autonomy level 1 (Observe). No schedule, no connection. |
   | **Issue triage** | Autonomy level 2 (Recommend). Reads through a GitHub or GitLab connection, if you choose one. |
   | **Scheduled report** | Autonomy level 1 (Observe) and a schedule on working days at 09:00. |
   | **Issue to pull request** | Autonomy level 3 (Prepare): each change waits for approval. Uses a GitHub or GitLab connection, if you choose one. |

   A starting point fills in the answers. You can change every one. It sets only fields an
   agent already has: instructions, autonomy level, a schedule and a connection.
2. Answer **The job**. Only "What is this agent for?" is required. **Boundaries** and
   **Style** are optional.
3. Choose **Draft without AI**. Guided setup works without a model provider: ORBIT builds
   the draft from your answers. If a model provider with an API key exists, you can pick
   it under **Style** and choose **Draft with AI** to polish the wording.
4. Review the draft. The name comes from your description, and **What it can do** says
   how far the agent may go, what it reaches and when it runs. Change the name or the
   instructions if you like.
5. Choose **Create agent**. To change more first, choose **Adjust in Agent Studio**.

The agent's page then says what the agent can do now and what is missing before its first
run. **Run agent** at the top starts one.

### With Agent Studio

1. Choose **Set everything myself**. Agent Studio shows one section at a time. The list on
   the left marks what is still missing.
2. **Identity**: give the agent a name and, if you like, a description.
3. **Instructions**: write how the agent should behave, whatever the task.
4. **Model**: pick the **Model provider** and the **Model**. Leave both as they are to use
   the model the harness is set up with. **Advanced** holds "Who manages the model"; you
   rarely need it, because choosing a provider sets it. See
   [From the demo to a real run](first-real-run.md#4-set-the-model-on-the-agent).
5. **Connectors and skills**: tick a connector, choose the **Connection** and tick the
   "Allowed capabilities". Attach skills here too. See [Connections](connections.md).
6. **Triggers**: add a schedule if the agent should run by itself. See
   [Triggers](#triggers).
7. **Autonomy and limits**: choose the autonomy level (1 Observe to 4 Autonomous) and the
   **Approval mode**. See [Autonomy](#autonomy).
8. Choose **Create agent**.

## Run and change an agent

- A new agent is a **Draft**. You can run a Draft by hand. Choose **Activate** on its page
  so that its schedules fire.
- To run it, choose **Run agent** on the agent's page, or use
  [Start work](start-work.md). The page shows the agent's instructions formatted, and the
  browser tab carries the agent's name.
- To change it, choose **Edit**. Agent Studio opens. Change a section and choose
  **Save changes**. Each save
  that changes the definition creates a new version. The **Versions** tab compares and
  restores versions.
- **Pause** skips its schedules and stops a 24/7 runtime. Runs already queued or running go
  on, and it can still be run by hand or in an agent team. **Archive agent** retires it and keeps its history.

If a run does not start or a write is refused, see [Troubleshooting](troubleshooting.md).

## Reference

The rest of this page is reference: every field, the rules behind each setting and the
API.

An agent is a versioned definition (`orbit.io/v1`) of *what* should run. It does not
contain an execution loop; a worker runs it through a harness adapter.

### Definition

| Field | Purpose |
|---|---|
| `metadata.name` / `description` / `labels` | Identity and grouping |
| `spec.harness` | Deprecated. New versions omit it; older versions may carry a harness `type` and `placement`. The harness is chosen per run (see [Harness and placement](#harness-and-placement)) |
| `spec.harnessConfig` | Harness-specific options, keyed by harness kind (`opencode`, `pi`) |
| `spec.model` | Harness-managed provider/model or a platform `openai_compatible` provider. A harness-managed provider can be named by its ORBIT name or the harness's own provider id ([providers](providers.md#harness-managed-providers-in-an-agent)) |
| `spec.instructions` | Trusted system prompt, kept separate from untrusted input |
| `spec.runDefaults.task` | Optional task pre-filled for manual runs, at most 96 KiB (the limit for the task of a run); never used as system instructions |
| `spec.connectors` | Connector bindings (`connector`, `connectionId`, optional unique `alias`, `capabilities`). A connector type can be bound more than once when every binding has an alias; tool names then use `connector_alias_capability` (`kubernetes_prod_pods_list`) |
| `spec.skills` | Skill slugs copied into the workspace before each run (see [Skills](skills.md)) |
| `spec.requiredTools` | Command-line tools (`kubectl`, `helm`, `jq`, …) a worker must have to run the agent, at most 16; see [Required tools](worker-profiles.md#required-tools) |
| `spec.triggers` | `manual`, `schedule` (cron, an optional IANA `timezone` that is UTC when omitted, and an optional `task`), `event` or `webhook`. Only manual and schedule start runs today; see [Triggers](#triggers) |
| `spec.autonomy` | `level` 1–4 (default 2, Recommend), `approvalMode` and `maxExecutionsPerHour` (1–10000) |
| `spec.resources` | Execution timeout (`timeoutSeconds`, default 300 = 5 minutes; Agent Studio edits it in minutes) and concurrency. Worker CPU/memory live on the worker setup. `network` (egress mode and allowed hosts) accepts only deployment defaults (see below) |
| `spec.memory` | `enabled`, `strategy` (`none`, `short_term` or `summary`; required when memory is enabled), `retentionDays` (1–3650), `maxEntries` (1–50, default 8) and `maxContextBytes` (512–65,536, default 16,000). See [Memory](#memory) |

### Upgrading agents with an output token cap

ORBIT reports token usage when available. A provider response limit applies to a
single model response. One run can involve many calls, and no supported harness
enforces a total token budget. Existing versions with `spec.resources.maxOutputTokens`
remain readable and exportable. New runs, reruns of those versions, imports and saves
are blocked. Already running work is unaffected.

If you accept running without a token budget, open **Autonomy and limits → Run limits** in
Agent Studio, choose **Remove cap** and save a new version. For YAML imports,
omit the field. Check affected schedules and continuous runtimes after upgrading
and re-enable any that stopped. Keep the agent paused if you need a hard cap.

### Autonomy

| Level | Behaviour |
|---|---|
| 1 Observe | Read-only capabilities; writes and side effects are denied |
| 2 Recommend | Analyse and propose; writes and side effects are denied (no approval path) |
| 3 Prepare | Writes/side effects require approval |
| 4 Autonomous | Allowlisted writes execute without approval |

Levels 1 and 2 deny writes regardless of approval mode; an approver cannot override that
(see [A write is denied](troubleshooting.md#a-write-is-denied)).
To allow approval-gated writes, raise the agent to level 3 (Prepare). Reads that are on the
connector allowlist are allowed at every level.

`approvalMode` is `auto` or `always`. Agent Studio offers them as "Follow the autonomy
level" (`auto`) and "Ask for approval for every write and side effect" (`always`). With
`always`, at level 3 and above every write and every external side effect asks for approval
(`evaluate_capability` in `crates/orbit-domain/src/autonomy.rs`). With `auto`, level 3 asks
and level 4 runs allowlisted writes without approval. The older value `writes` is still
accepted and behaves exactly like `always`; Agent Studio shows such an agent as `always`. See
[Approvals](approvals.md).

Approval is enforced by the platform (`evaluate_capability`), never by the prompt. The
tool policy layer can add argument-level restrictions and approvals on top
([tool-policies.md](tool-policies.md)).

### Network egress (not enforced yet)

Omit `spec.resources.network` or use `mode: default` with no hosts. ORBIT adds no
egress isolation. Saves, imports and starts (including schedules) reject `denied`,
`allowlist` and any nonempty `allowedHosts`. Previous versions remain readable and
exportable. Existing runs continue with their original infrastructure controls.

Before upgrading, enforce and verify isolation on worker or Job pods, for example
using a Kubernetes NetworkPolicy and a CNI that enforces it. Only then remove the
legacy policy in Agent Studio under **Autonomy and limits → Run limits**, save and
check affected schedules and continuous runtimes. Keep agents paused if isolation
cannot be guaranteed.

### Triggers

An agent runs when someone starts it, or on a schedule. Only these two start runs today:

- A **manual** run starts from the agent page, [Start work](start-work.md) or the API.
- A **schedule** trigger fires on its cron expression, but only while the agent is
  **Active**. Expressions have the standard five fields (minute to weekday) or are a
  nickname such as `@daily`; a seconds or year field is refused. A schedule saved with
  one before this rule keeps running, but at most once a minute, and saving the agent is
  refused until it has five fields. A schedule on a Draft, Paused or Archived agent is
  skipped. A schedule also skips a tick when no run can start then, for example because the
  agent is at its concurrent-run limit. After five consecutive failures to start a run the
  trigger is disabled.

If a schedule does not run, see
[A schedule never fires](troubleshooting.md#a-schedule-never-fires).

`event` and `webhook` triggers are saved with the agent, but nothing fires them yet.
Agent Studio says so next to each one. It does not offer "+ Webhook" while
`GET /api/v1/meta` reports `features.webhookTriggers` as false.

**Keep running (24/7)**, under ⋯ on an agent's page, runs the agent again and again on a
worker and keeps its session. A harness process that stays alive between those runs needs a
worker started with `ORBIT_WORKER_INSTANCES=true` and the OpenCode harness; on any other
worker each run starts the harness again. It asks before it starts, because
it uses a worker's capacity until you choose **Stop 24/7**. An ordinary run does not need it.
Both show only to people who may change the agent.

### Memory

ORBIT stores durable per-agent memory in PostgreSQL (`agent_memory`) and injects a bounded,
task-relevant selection into each run's payload:

- **Curated knowledge**: `preference`, `fact` and `state` entries.
- **Episodic memory**: `short_term` or `summary` entries written after successful runs as a
  compact task + outcome summary (not the full raw output).

Retrieval ranks entries by task-token overlap, kind (preferences/facts/state first) and
recency, then enforces `maxEntries` and a strict `maxContextBytes` budget. Expired entries
and entries older than `retentionDays` are not retrieved. The hourly memory pruner removes
expired rows. Each execution timeline shows **Memory** events for what was retrieved
(count, kinds, byte size and bounded previews) and what was stored after a successful run;
failed retrieval/storage is a warning and never fails the run.

**Agent Studio** (Autonomy and limits → Memory) sets enabled, strategy, retention, entries
and byte budget. The agent page **Memory** tab lists stored entries and lets an editor add,
edit, delete or clear them. The same operations are available through
`GET/POST /api/v1/agents/{agent_id}/memory` and
`PATCH/DELETE /api/v1/agents/{agent_id}/memory/{memory_id}`. Reading needs `agents:read`
and visibility of the agent; changes need `agents:write` and manage access.

Memory content is stored as ordinary text in the database (not encrypted as a secret) and
may contain model output. Avoid storing credentials; use secrets/worker variable sets for
those. Starting with this release, existing `short_term`/`summary` rows remain readable and
new run summaries are capped around 4 KB.

### Lifecycle

A new agent is a **Draft**. Draft → Active ⇄ Paused → Archived. A Draft can be run by hand;
its triggers only fire once it is Active. Use **Pause** and **Resume** on the agent page:
while an agent is paused its schedules are skipped and a 24/7 runtime stops. Runs already
queued or running go on, and it can still be run by hand or in an agent team. **Archive agent** stops triggers and means the agent can no
longer run or be edited; its versions and execution history are kept. **Restore agent**
(also offered in the Archived filter of the Agents list) activates an archived agent again.
**Delete permanently** is offered only for archived agents. The confirmation lists what goes
with the agent (executions, triggers, tool policies, memory, and notifications that are deleted or
no longer sent for it), and the audit entry records the same list. An agent that an agent
team, a worker setup or a responsibility that is not retired still names, that agent team
runs used, or that has a run still queued, running or waiting for a decision, cannot be
deleted: the page names them so you can remove it there first (the API answers `409` with
them in `details`, path `usedBy`; `GET /api/v1/agents/{id}/delete-impact` returns both
lists).
Bulk **Delete permanently** in the Agents list (`POST /api/v1/agents/bulk/delete`) also
deletes only archived agents: any other agent is refused with `conflict` and stays
selected, so archive it first.

Editing creates a new immutable version; executions pin the version they started with.
Undoing a change (returning to an earlier configuration) is saved as a new version too;
saving without changes creates none, and a change to only the name, description or labels
does not create a version. The **Versions** tab compares any two versions and restores an
earlier one; an organization can require changes to be proposed and approved first (see
[Versions and change review](change-review.md)). Run an agent from its page,
[Start work](start-work.md), or the API.

### Agents list

The Agents list filters on the server, and the filters are kept in the page URL so a
filtered view can be shared or reloaded:

- `status`: `draft`, `active`, `paused`, `archived` or `current` (everything that is not
  archived).
- `q`: words that must each appear in the name, description, slug or harness. `%` and `_`
  match themselves.
- `team`: an access team id, or `none` for agents without an owner team.
- `visibility`: `private`, `team` or `org`.
- `attention=true`: agents that are not archived and have a run waiting for approval, or
  whose latest run failed or timed out. The list calls this **Needs attention**.

`GET /api/v1/agents/counts` returns how many agents match `q`, `team` and `visibility` in
each status, plus `attention`; the list shows them on its status filter. Each agent in
`GET /api/v1/agents` carries `activity`: its latest run (`lastRun`, ignoring archived
runs), how many runs are `running` (queued, dispatched or running), how many are
`awaitingApproval`, `needsAttention`, and `nextTriggerAt`, the next enabled schedule. Only
Active agents have a next trigger, because schedules skip other agents.

### Agent Studio

Agent Studio is the full form for an agent. It is the same screen whether you create an
agent (**Agents → New agent → Set everything myself**, or **Adjust in Agent Studio** from
Guided setup) or change one (**Edit** on its page). It shows one section at a time; the
section rail on the left shows what is missing:

1. **Identity**: name and description.
2. **Instructions**: the instructions, a default task and constraints.
3. **Model**: the model provider and the model. Under **Advanced**: who manages the model
   (the harness, or ORBIT with an ORBIT provider, which is a model provider whose API key
   ORBIT holds). A new agent starts with what fits the harness its runs use, and choosing
   a provider sets it. A saved agent keeps its value. Claude Code cannot use an ORBIT
   provider
   ([Harnesses](harnesses.md#harness-cards)).
4. **Connectors and skills**: bind connectors to a saved connection and choose the
   "Allowed capabilities" (see [Connections](connections.md)); attach skills. Under
   **Advanced**, "Command-line tools": tick the tools the agent runs itself. Ticking a tool
   limits which workers can take the run: only a worker that has every ticked tool takes
   it. Agent Studio lists the tools its skills already need.
5. **Triggers**: schedules, events and webhooks (see [Triggers](#triggers)).
6. **Autonomy and limits**: autonomy level, "Approval mode", and under "Run limits" the
   timeout, concurrent runs and runs per hour.
7. **Access control**: owner team and visibility ([access teams](access-teams.md)). This
   section appears only with a license that includes access control.

Examples are shown under a field as "For example: ...", never inside it, so an empty field
is empty.

If you have unsaved changes and try to leave, close the tab or follow a link, Agent Studio
asks first. Saving does not prompt.

Agent Studio remembers the version you started from and sends it as `expectedVersion`. If
someone else saved a newer version first, it shows "Someone saved version N while you were
editing" and the API refuses your save with 409: "this agent changed while you were
editing". Reload, then make your change again.

### Harness and placement

The harness is the execution environment, not the agent's identity. For a run, ORBIT picks
the harness in this order: the `harness` sent with the request (`harnessOverride` is an
older name for the same field) or saved on the schedule that starts the run, then the
harness stored on an older agent version, then the
installation default harness (one setting for the whole installation). The default is set at
**Settings → General → Installation default harness** ([settings](settings.md#general)). If
none of these exists, the run is refused with a validation error on `harness`.

Placement (`auto`, `local`, `docker`, `kubernetes`) says which kind of worker may take the
run. `POST /api/v1/agents/{id}/executions` accepts `placement` for that run only;
"Where" in [Start work](start-work.md) sends it. Without it, the placement stored on an
older agent version applies, else `auto`. Team runs accept `harness` too
(`harnessOverride` is an alias; see [agent teams](agent-teams.md)).
