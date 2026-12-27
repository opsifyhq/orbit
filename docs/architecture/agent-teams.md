# Agent Teams and connector bindings

## Model

```text
Connection ──credential + config──► Agent connector binding ──capabilities──► Execution
                                           │
Agent Team ──ordered agents───────────────┘
     │
     └── TeamRun → one normal execution per agent, sequential
```

- **Connection**: one external account/credential, e.g. a GitHub token. It can be reused
  by many agents.
- **Agent connector binding**: the connector, `connectionId` and capability allowlist
  stored on the agent version. This is where a connection is attached.
- **Agent Team**: orchestration. Each step inherits the connections and capabilities of
  its agent. The team can additionally share connections with every step through
  `connectionIds`, and its work source connection is added when the work source is
  enabled (see "Team definition fields").
- **Team skills and instruction**: shared by every step. Agent-level instructions define
  the role. The first agent is the primary agent; later agents are subagents.
- **Team repository**: optional `repository` and `branch` are structured checkout
  settings. They are passed to the worker's `repo.checkout`; instructions alone do not
  drive checkout. A run can override the team repository. Teams that only use GitHub
  API capabilities leave this empty; checkout is skipped and issue list/comment/update
  tools work without a local clone.
- **Execution mode**:
  - `pipeline`: one ORBIT execution per agent, sequential.
  - `native`: one OpenCode execution; later team agents are materialized as
    `.opencode/agents/*.md` subagents and the primary delegates to them. This supports
    OpenCode's internal feedback loop and shared workspace. Subagent dispatches are not
    separate ORBIT executions.
  - `workflow`: a graph of steps and conditional lines; one ORBIT execution per step
    run, with parallel branches, joins and bounded loops. The rules are in
    `crates/orbit-domain/src/workflow.rs`, the run-time part in
    `crates/orbit-api/src/team_workflow.rs`; see
    [decision 0015](../decisions/0015-team-workflows.md). A step with outcomes reports
    one through the broker's `report_outcome` tool or, as before, in the last
    `OUTCOME:` line of its answer; the tool wins, and the step records which one routed
    it (`reportedVia`: `tool`, `text`, or `operator` when a person chose the outcome). A step whose execution failed has no outcome, whatever it
    reported.
- **Where the code lives**: the run definition, step starts and the run state machine
  are in `crates/orbit-api/src/team_runs.rs`. The HTTP handlers
  (`handlers/teams.rs`, `handlers/team_queue.rs`) and the background loops
  (`background.rs`, `dispatcher.rs`, `team_outcomes.rs`) both call into it; the loops
  never import a handler.
- **Per-agent models**: each step already uses its own agent's model. A team-level
  `model` override applies to all steps, and a step-level `model` override wins over it:
  `{ "provider": "...", "model": "...", "management": "platform|harness" }`.
- **Multi-repository workspace**: `repositories[]` entries
  (`connectionId`, `repository`, `path`, `primary`, `branch`) are checked out
  sequentially into the execution workspace. A single repository keeps the current root
  layout; multiple repositories clone into their declared `path` subdirectories. Paths
  are validated so nothing can escape the workspace. Git tools accept a `repository`
  argument (`repo.commit`, `repo.push`, `pulls.create`, `merge_requests.create`).

## Team definition fields

The team `definition` (`TeamDefinition` in `crates/orbit-api/src/team_runs.rs`):

| Field | Meaning |
|---|---|
| `mode` | `pipeline` (default), `native` or `workflow` |
| `workflow` | for `workflow` mode: `nodes` (id, name, agentId, instructions, outcomes, maxRuns, model, position) and `edges` (id, from, to, when, outcome); `steps` is then derived |
| `triggers` | schedule-only team triggers (`cron`, optional `timezone` and `task`). Stored with the team definition and reconciled into the `triggers` table. |
| `instructions` | team goal, configured system context for every step |
| `steps` | ordered agents, each with an optional `model` override |
| `skills` | skill slugs materialized for every step |
| `harness` | harness for the steps; a run may override it with `harness` (`harnessOverride` is accepted as an alias), and the fallbacks are the agent's legacy harness, then the installation default |
| `model` | team-level model override |
| `connectionIds` | connections injected into every step in addition to the agents' own bindings |
| `nativeSubagentConnections` | `native` mode only: the subagents use their own connector bindings. Off by default; a team whose subagents have bindings is then refused |
| `envMappingIds` | environment mappings injected into every step |
| `repository`, `branch`, `repositories[]` | checkout settings (see Model) |
| `workSource` | automatic issue discovery (see Work source and queue) |
| `autonomy` | one autonomy level and approval mode for the team; when empty, each step follows its agent's own (see [Team autonomy](../guide/agent-teams.md#team-autonomy)) |
| `workerProfileId`, `autoLaunch` | when `autoLaunch` is true, the API launches a worker from the profile for each step's execution |
| `timeoutSeconds` | wall-clock timeout per step, 1 to 86400; when empty, each step uses its agent's own timeout (`spec.resources.timeoutSeconds`), but at least 3600 |

## Attaching a connection

1. Create the credential under **Connections**.
2. Open each **Agent** in Agent Studio.
3. Enable the connector and select the same connection.
4. Select only the capabilities that agent needs.

Example for a GitHub coding team using one connection:

| Agent | Capabilities |
|---|---|
| Primary coder | `issues.list`, `issues.get`, `issues.update`, `repo.checkout` |
| Builder | `repo.checkout`, `repo.commit`, `repo.push`, `pulls.create` |
| Tester | `repo.checkout`, `checks.list` |
| Reviewer | `checks.list`, `pulls.get`, `pulls.list`, `issues.comment` |

The GitHub connection should set `defaultRepository` (and optionally
`allowedRepositories`). `repo.checkout` clones that repository before the harness starts.

## Minimal GitHub issue flow

1. Create a GitHub connection with a PAT that can read issues and push branches.
2. Create two agents:
   - **Primary / issue triage**: GitHub capabilities `issues.list`, `issues.get`,
     `issues.update`.
   - **Builder**: `repo.checkout`, `repo.commit`, `repo.push`, `pulls.create`.
3. Create a skill such as `github-issue-loop` that tells the agent:
   - list issues with label `agent-ready`,
   - choose one,
   - comment/assign/label it,
   - work only on that issue,
   - report the issue number and plan.
4. Create an **Agent Team** with the primary agent first and the builder second.
   Add the skill at team level.
5. Team instruction example:

   ```text
   Pick one open issue labelled agent-ready and fix it. Report the issue number,
   changed files, tests run and the branch. Do not pick another issue in this run.
   ```

6. Run the team. The primary lists/selects the issue; the builder receives the previous
   output, clones the repository, makes changes, commits and pushes.
7. Approve any write action according to the team's fixed autonomy policy, or the step
   agents' own settings when the team follows them.

## Native OpenCode team

A native team is created with `mode: "native"`. The primary agent is the first agent;
the remaining agents become OpenCode subagents. ORBIT materializes their instructions,
model and description into the execution workspace. The primary is instructed to use the
task/subagent tool.

Each subagent file carries its own permission rules, because OpenCode merges an agent's
rules over the global ones and the last matching rule decides. The worker profile's
Web Search and WebFetch switches are therefore repeated as `websearch`/`webfetch`
denials at the end of every subagent's rules, after the `*` allow a subagent needs, so a
subagent cannot use a web tool the profile forbids (#451). This follows the rule order
in OpenCode 2.3.0's permissions documentation ("the last matching rule wins"; "agent
rules are appended after global rules"; `webfetch` and `websearch` are permission
actions); it has not been recorded in a real native-team run.

The run stores each subagent as a reference (id, name, description, model). Their system
prompts are not stored in the execution or team-step input, because team viewers can
read that input and a subagent may be private: the worker receives the current prompt
when it claims the step (`GET /api/v1/worker/executions/{id}/context`).

The example loop skill lives at
`docs/examples/skills/github-issue-loop/SKILL.md`. It covers issue selection, builder
feedback, tests, commit/push, PR creation, checks and issue labels.

Native mode currently requires an OpenCode primary agent. Subagent tool calls are
visible as one ORBIT execution. The connector tools come from the primary agent's bindings
and the team's connections. With `nativeSubagentConnections`, the subagents bring their own
bindings too; see [ADR 0033](../decisions/0033-native-subagent-connector-bindings.md).

Pi does **not** have an equivalent primary/subagent configuration in the tested 1.5.2
release, so native Agent Teams are rejected for Pi. Pi can still use **pipeline** mode:
each agent is a separate ORBIT execution, with explicit output handoff but without a
shared workspace or an internal feedback loop.

## Work source and queue

A team can discover its own work. Set `workSource` on the team definition:

```json
{
  "provider": "github",
  "enabled": true,
  "connectionId": "…",
  "repository": "owner/repo",
  "labels": ["agent-ready"],
  "claimLabel": "agent-in-progress",
  "doneLabel": "agent-done",
  "failedLabel": "agent-failed",
  "maxItems": 5,
  "maxAttempts": 1,
  "pollSeconds": 60,
  "autoRun": true
}
```

GitLab uses the same shape with `project` or `groupId` instead of `repository`. A
`boardId` is refused while the source is enabled (see below).

The API dispatcher (`dispatcher.rs`) runs every 15s:

1. Takes a per-team Postgres advisory lock (replicas never double-dispatch). A scheduled
   pass skips a team whose lock is held; a poll asked for now waits for it. Holding the
   lock, it reads the team again and decides from that row whether the team is due.
2. Scans matching open issues oldest first, page by page, skipping keys already in
   the queue (see [Scanning order and bounds](#scanning-order-and-bounds)).
3. Stores a `team_queue_item` (unique per `team_id, external_key`) with its claim open,
   under the key that names the issue for the whole organization (see
   [Source claims](#source-claims)).
4. Claims the issue by adding the claim label and removing the ready labels, by name,
   then records the claim as confirmed.
5. If `autoRun`, starts pending items via the same queue-item runner the UI uses.

Auto-run acts as the **team owner**: the shared preflight checks the owner's access to the
team, its agents and connections, and the run records the owner as its requester. A team
without an owner (or with a disabled owner) does not auto-run; its items stay `pending` and
`lastPollError` says why, until an owner is set or the items are started by hand. When the
preflight refuses a claimed item, the item becomes `failed` with the reason (retryable once
the access is fixed). A start that only comes too early is not a refusal: when the license's
daily limit or an agent's hourly quota is reached, no harness is available or the storage
fails, the item returns to `pending` without spending an attempt, the poll starts no other
item and `lastPollError` says why. Later steps of an `autoLaunch` team launch as the run's requester, or
as the team owner when the requester no longer exists.

A claim the source refuses withdraws the item. `lastPollAt` / `lastPollError` are
visible in the UI. An issue whose repository or project is outside the connection's
`allowedRepositories` / `allowedProjects` is not claimed; the poll error names it.

### Scanning order and bounds

`maxItems` is how many issues one poll may dispatch. It is not how many records a
poll inspects (#660). The provider's listing also returns records that cannot be
dispatched: pull requests carrying the labels (GitHub), and issues the team already
queued or completed that still carry them. A poll reads past those.

- **Order.** Issues are listed by creation time, oldest first, and dispatched in that
  order. A new issue waits behind older eligible ones.
- **Pages.** A poll requests pages of 50 records until it has dispatched `maxItems`
  issues or the listing ends. It requests at most 5 pages (250 records) and scans for
  at most 30 seconds.
- **Across polls.** The team keeps the page the next poll starts at. A poll that
  dispatched its budget stays on the same page, because claimed issues leave the
  listing and the rest moves up. A poll that ran out of pages or time continues on
  the next page. At the end of the listing the scan covers the pages before its
  starting point once and then starts over at page 1. Every matching issue is
  therefore reached within a bounded number of polls, also when the listing changes
  between polls. An issue that regains its label on an earlier page waits until the
  scan starts over.
- **Deduplication** is unchanged: `(team_id, external_key)` is unique, so an issue is
  queued at most once per team, across restarts and replicas. Two teams on the same
  source each keep their own queue and cursor; the claim removes the source label, so
  the second team normally no longer sees the issue.
- **Failures.** A throttled answer (429, or 403 with `Retry-After` or an exhausted rate
  limit) or a failed page stops the scan for this poll. Nothing is retried before the
  next poll, which resumes at the same page. After a throttled answer the team is not
  polled again before the delay the provider named has passed (60 seconds when it
  named none, at most one hour), whatever `pollSeconds` says. `lastPollError` names the page and the
  reason. It also says when a poll inspected its 250 records without filling the
  budget and where the scan continues.
- **Other teams.** Two teams are polled at the same time. A poll checks its time
  before every claim and every auto-run start (30 seconds for the scan, 60 in total),
  so the hard cutoff at 90 seconds only ends a request that hangs.

GitLab is listed and paged the same way (`order_by=created_at&sort=asc`), per project
or per group with its nested groups, and goes through the same dispatcher. The tests
run the claim, recovery, paging, time budget and throttling cases for both code hosts
against counting stand-ins (#699). Paging and competing claims were also seen once
against a live GitLab CE 19.6.4
([record](../development/provider-conformance.md#live-project-qualification-762-701)); the
time budget and throttling only against the stand-ins.

- **Boards.** The issue listing is not narrowed to a board. An enabled source with a
  `boardId` fails validation (`workSource.boardId`), and a definition stored before
  that rule is not polled: the dispatcher records the reason in `lastPollError`
  without sending a request.
- **Item identity.** A GitLab item is keyed `{project}#{iid}`: the configured
  `project` for a project source, `references.full` for a group source. A record of a
  group listing that carries no project reference is skipped and counted in
  `lastPollError`, because its IID alone is shared by every project of the group. A
  project configured by numeric id is keyed by that id, so the same issue seen through
  a group source has another queue key. Its owner is the same under both: ownership
  is recorded by the project's id, not by this key (#700).
- **Throttling.** `429`, or `403` with a spent limit, stops the poll after one request.
  `Retry-After` is honoured; without it the default wait applies.

The per-team advisory lock is derived from the whole team id.

### Source claims

An item taken from a work source is stored before the source is touched, so a stored
item alone does not prove the issue was claimed (#661). Each such item carries a
`claimState`:

| `claimState` | Meaning | Can start |
|---|---|---|
| absent | No source claim: a manual item, or one stored before this state existed | yes |
| `claiming` | The label write is not confirmed | no |
| `claimed` | The source confirmed the claim | yes |
| `ambiguous` | The source does not say whose the issue is; an operator decides | no |

The start is refused in the database, for the Run button, the API and auto-run alike.

- **Interruptions.** A stop between storing the item and the label write, and a label
  write whose answer is lost (timeout, connection error, 5xx, 408, 429), both leave
  the item `claiming`. Only a 4xx refusal of the first request proves nothing changed
  at the source; it withdraws the item and the next poll starts over. A GitHub claim
  is two requests (add the claim label, remove the ready label). When it stops after
  the first, the item stays `claiming`, also when the second request is refused: the
  claim label is on the issue, so the item is never dropped from under it.
- **Reconciliation.** Each poll first reads the issue of up to 10 due `claiming` items,
  under the team lock:
  - it still has a source label: what is missing of the claim is written, from the
    labels just read. A claim label that is already there is not added again;
  - the claim label is there and the source labels are gone: the claim is confirmed
    without a write;
  - it is closed, or has neither label: `ambiguous`. Nothing is written or dropped.

  A claim is only settled through the connection it was made with. If the work source
  now names another connection, the item becomes `ambiguous`.
- **Bounds.** A failed read or write is tried again after 1, 5, 30 and 120 minutes,
  with one read per check. The next failure makes the item `ambiguous`.
- **Ownership.** One team at a time holds an issue; see [Who owns an issue](#who-owns-an-issue).
- **Release.** Cancelling an item can give its issue up; see
  [What cancelling does to the issue](#what-cancelling-does-to-the-issue).
- **Operator.** `claimState`, `claimAttempts`, `claimNextAt` and `claimError` are on
  every queue item, the queue shows them, and `lastPollError` counts the items that
  wait for a decision. `POST …/queue/{itemId}/claim` with `{"action": "recheck"}`
  starts the checks over; `{"action": "confirm"}` records that the issue is the team's.
  Cancelling the item gives it up; see Release above for what happens to the label.
  Retry and requeue of a cancelled item are refused (409) while another team holds
  the issue.
- **Source off or unusable.** With the work source disabled, or its connection or
  credential gone, nothing is read or written. Open claims stay blocked and visible and
  settle at the first poll after the source is back. The state is in PostgreSQL only;
  no event is involved.

Labels are changed by name on both code hosts: GitLab with `add_labels` and
`remove_labels` in one request, GitHub by adding to and deleting from the issue's
labels, one request each. The list as a whole is never written, so a label somebody
adds while a claim, a release or an outcome is being written stays. The same holds
for the outcome labels of a GitHub run without a delivery policy. This was run against stand-ins that record every request, not
against GitHub.com or a GitLab instance.

#### Who owns an issue

One team of an organization at a time can hold an unfinished item (`pending`, `running` or
`failed`) for an issue, whatever connection or credential reaches it. The first team to store
its item owns the issue. Another team neither queues it nor writes labels, also when the
ready label comes back. A unique index in the database decides this. Replicas of one team are
kept apart by the team lock.

The index uses an *owner key* (`orbit_domain::work::ownership_key`): the organization, the
code host instance, the repository's stable id and the issue number.

- **The repository id** comes from the code host: `project_id` of a GitLab issue, and on
  GitHub one read of the repository per poll, only when an issue is about to be claimed. A
  path is never used instead, because it cannot tell a renamed repository from another one.
  An issue whose repository id is unknown is not claimed; `lastPollError` names it.
- **The instance** is the origin of the connection's `baseUrl`. Give every connection to one
  instance the same `baseUrl`. Two addresses that ORBIT does not know to be the same (a
  service name inside the cluster next to the public name, for example) give two keys. For
  GitLab the declared key below still gives the issue one owner. For GitHub Enterprise only
  the claim label then protects it.
- **Other organizations and installations** are not covered: each sees only its own queue,
  and the claim label is the only signal between them. An issue that already has the claim
  label, and that no team of this organization holds, is not claimed and not written to;
  `lastPollError` says so without naming anyone. Two organizations that read the issue at the
  same moment can still both claim it. So can another organization after somebody removed the
  claim label by hand; the first item is then not touched, and the other organization does
  not see it. Use different claim labels, or one organization per repository, where that
  matters.
- **Items from an older release** without an owner key keep the earlier rule, one owner per
  connection and issue, and their claim label keeps other teams away.

Saving a team adds a check. When enabled sources of the organization have overlapping
project, repository or group paths and different API addresses, ORBIT reads the project,
repository or group through the approved connections and requires that each instance reports
its own host. It refuses equal hosts, an identity it cannot read, and missing access; the
error names no other team or connection. The check sees saved teams only. Two saves at the
same moment, a later change of a connection, or a numeric id next to a path can escape it, so
the check at claim time still counts.

#### One GitLab instance behind two addresses

GitLab documents no instance id that a project token can read, but it builds the links in its
answers from the one address it is configured with. Each GitLab item therefore also has a
*declared key*: the host of the issue's `web_url`, the project id and the issue. Only one
unfinished or held item may have it, whatever address reached the issue. A poll that finds
the issue held this way claims nothing and says that the instance reports the same address as
one that another connection of this organization reaches.

| Situation | Result |
|---|---|
| The issue has no usable `web_url` | Not claimed; the poll says so |
| Two instances report the same address (a default, or a restored copy) | They count as one; the second is refused. Give each its own external address |
| Two instances under different paths of one host | They count as one |
| A Geo secondary with its own external address | Counts as another instance |
| An item queued before this rule | Not covered until it ends |

This rests on behaviour that GitLab's documentation implies. It is tested against stand-ins,
not against a real instance behind two addresses. GitHub has no declared key.

#### What cancelling does to the issue

| The cancelled item | The issue | The claim label |
|---|---|---|
| never ran | is given up | is removed when it is still this item's label |
| ran, and its last attempt is held for a decision | stays with this team (`releaseState: kept`, with the reason) | is not touched |
| ran, and no attempt is held | is given up | follows the run's outcome (see [Closing the loop](#closing-the-loop)): since the run started, the labels are the run's |

**An item that never ran.** ORBIT reads the issue and removes that one label only when the
dispatcher confirmed writing it, or an operator confirmed the claim, and no run or earlier
release has taken it over since. No other label changes, and the ready labels are not put
back. The cancellation waits at most five seconds for this and does not depend on it. The
result is `releaseState`:

| `releaseState` | Meaning |
|---|---|
| absent | Nothing to give up: a manual item, an item that has had a run, a claim that was released before, or an item claimed before ORBIT kept track of this |
| `pending` | Not settled yet; tried again when the team's work source is polled, after 1, 5, 30 and 120 minutes. It waits while the work source is disabled |
| `released` | The claim label is off the issue, or was not on it |
| `kept` | The label stays, or the issue stays with this team; `releaseError` says why |

The label is kept when the claim was never confirmed (it may be another installation's), when
the code host refuses the read or the removal, when the work source now uses another
connection, or when the attempts run out. It is left alone without an error when another team
took the issue in the meantime. A claim that is confirmed after the item was cancelled is
released at the next poll. Retry or requeue forgets the release and does not claim the issue
again.

**A held attempt.** An attempt that wrote to the code host and is held for a decision (see
[Run advancement and recovery](#run-advancement-and-recovery)) keeps the issue, whatever the
item's status. No other team of the organization queues or claims it. The issue is free again
once the attempt is reconciled or the code host shows that it left nothing. An operator's
closure does not free it, because a closure verifies nothing. When the hold is placed after
the cancellation, the item owns the issue from that moment; a team that took the issue in
between keeps it. An item cannot be made pending again while it is held.

The unique index does not cover a cancelled item with a held attempt. ORBIT looks for one
when a poll finds the issue. Two items that both existed before that rule are left as they
are.

**A run without a completion policy.** ORBIT records and can check writes only under a
policy. Without one nothing could ever resolve a kept claim, so the issue is given up and
another team may take it at its next poll. A late write of the cancelled run changes neither
item. Whether the run left a branch or a pull request is for a person to look at. Use a
completion policy where that matters.

### Repository scope of queue items

A queue run uses the team's connection credentials, so an item may only target the
team's own repositories, the same rule as `POST …/runs` (#384):

- `POST …/queue` refuses (422) an item whose `repository`, `payload.repository` or
  `payload.repositories[].repository` is not the team's `repository`, one of its
  `repositories[]`, or the work source's `repository` / `project`. For a GitLab work
  source with a `groupId` path, projects under that group path are accepted too.
- Starting an item checks the same rule again, so an item stored with a foreign
  repository is refused and marked `failed` before any run is created. For a GitLab
  group given by numeric id, items already in the queue (which the dispatcher found in
  that group) are accepted; new items from callers are not.
- The outcome writer below only reads and updates issues in the work source's own
  repository or project (or a project of its group), and only when the connection's
  `allowedRepositories` / `allowedProjects` (if set) includes it. Otherwise it skips the
  side effects and closes the item.

### Declaring the expected result

An enabled GitHub or GitLab work source can have a `completionPolicy`: what must exist at the
code host before a run counts as done. [ADR 0019](../decisions/0019-github-completion.md)
describes the two goals and the evidence for each. Required check IDs select the checks the
worker runs. The policy does not change permissions or how the run itself ends.

**The delivery result.** A run with a policy gets a delivery result next to its status:
`completed`, `incomplete`, `partial`, `validation_failed`, `rejected`, `cancelled`,
`uncertain`, `pending` or `unverified`. ORBIT decides it once, from its own records of writes,
checks and reviewer decisions and from the comparison with the code host, and stores it in the
run's `delivery` field with a reason, the evidence and a next action. The queue item shows the
same `delivery` and `nextAction`. `GET /api/v1/team-runs/{id}/delivery` returns the comparison
with the code host.

| Result | What happens to the issue and the item |
|---|---|
| `completed` | The done label and the completion comment are written. No other result writes them |
| The run succeeded but the required pull request is missing | The item does not succeed: it ends `failed`, or is retried when the next row applies |
| No write was attempted | The item is retried automatically while it has attempts left |
| A required step was rejected, the run was cancelled, or a write has no confirmed result | The item waits for an operator |

The delivery result section of ADR 0019 has the whole table.

**On GitLab** a finished run gets the result `unverified`, never `completed`, because GitLab
guarantees none of the evidence by default
([GitLab policy runs](../decisions/0019-github-completion.md#gitlab-policy-runs-695)). The
exception is a connection that opts in to the
[qualified project profile](../decisions/0020-shared-delivery-contracts.md#opt-in-gitlab-project-qualification-762).
The start is refused when ORBIT cannot resolve the project. Check results are bound to the
attempt, the instance and the project id, and count once ORBIT has read the delivered commit
from GitLab.

**How it is stored.** A GitHub run stores the policy as a version 1 `completionSnapshot`. A
GitLab run stores a version 2 `deliveryBinding` with the project id and path GitLab returned at
the start ([ADR 0020](../decisions/0020-shared-delivery-contracts.md)). One evaluator decides
both.

**Writing the result to the issue.** The queue item closes on the delivery result. After that
ORBIT reads the issue, posts the comment unless its own comment is already there, and adds and
removes only the work source's own labels. Only a `completed` result has a comment. Each
operation is `pending`, `synchronized`, `failed` or `needs_review` at
`GET /api/v1/team-runs/{id}/issue-sync`; the queue item shows the worst as `syncState`. Failed
attempts repeat after 1, 5, 30 and 120 minutes and then stop.
`POST /api/v1/team-runs/{id}/issue-sync/retry` writes what is outstanding and starts no run.

ORBIT recognises its comment by a hidden marker and by the account that wrote it. A copy by
somebody else, a duplicate, or a marked comment it cannot attribute sets `hold` on the
operation and waits for a person; ORBIT never answers it with a second comment. Each operation
belongs to the code host and instance it was planned for. See "Issue synchronization" and
"Issue synchronization on both code hosts" in ADR 0019.

A team without a policy has none of this: its issue is updated in one pass when the run ends.

## Closing the loop

After a team run has ended, a separate loop (`team_outcomes`) mirrors the outcome to the
source issue through the connector:

| Outcome | Labels | Comment |
|---|---|---|
| succeeded | claim label removed, `doneLabel` added | Posted once, with confirmed GitHub PR links; on GitLab without links |
| failed (attempts left) | claim label removed, ready labels restored | — |
| failed (exhausted) | claim label removed, `failedLabel` added | — |
| cancelled (the run or its queue item was cancelled) | claim label removed, `failedLabel` added | — |

For a GitHub work source, a rejected shell command, edit, commit, push or PR
creation without a confirmed PR fails the team run and queue item. The error
names the action. The claim is released with the failed label and no automatic
retry or success comment. The underlying execution still records the harness
exit. A confirmed PR in the run allows an otherwise successful task to finish
despite an optional refusal. This rule assumes an issue-to-PR task. ORBIT
cannot infer whether a refused shell command was optional on a no-PR task.

The worker records the URL from a successful GitHub `pulls.create` response.
Completion comments include each verified pull request link of the source repository once,
even if the final summary omits it. The link must be on the connection's own GitHub:
github.com, or its GitHub Enterprise Server. Links in the summary, other runs and unconfirmed
operations do not supply links. A link of another form than
`<instance>/<owner>/<repo>/pull/<number>`, or a write of an older worker that reported no
link, gives a comment without one.

The queue item records `succeeded`, `failed` or `cancelled` accordingly, and failures
respect `maxAttempts`. A run is never retried automatically when one of its executions was
ended by the platform because its worker went away (`worker_lost`, `worker_oom`,
`worker_evicted`, `worker_exited` or `harness_unresponsive`): its side effects are unknown,
so its item ends `failed` and an operator decides whether to run it again. Nothing runs after
such a step either, even through a workflow's "failed" line. The decision is read from the
stored execution error, so it holds whichever path (reaper, launch poller or outcome loop)
handles the run first, and across API restarts. `worker_did_not_start`
is not in that list: nothing ran, so the item keeps its retry. Operators can retry, requeue or cancel an item from the UI or
`POST …/queue/{item_id}/{retry|requeue|cancel}`:

| Action | Allowed from | Effect |
|---|---|---|
| `retry` | `failed`, `cancelled`, and only while `attempts < maxAttempts` | back to `pending`, consumes an attempt |
| `requeue` | `pending`, `failed`, `cancelled` | back to `pending`, no attempt consumed; never revives `succeeded` or `running` items, and refused (409) while the previous run's execution is still stopping |
| `cancel` | `pending`, `running`, `failed` | `cancelled`; the item's run is cancelled and its live execution is asked to stop (a queued one is cancelled outright). A `running` item gets the cancelled outcome above on its source issue; if the connector fails, the item stays `running` until the outcome loop applies it |

Item status is limited to `pending`, `running`, `succeeded`, `failed` and `cancelled`
(a CHECK constraint since migration 0041).

## Run advancement and recovery

Every API replica runs the team-run loop every 2 seconds. These rules keep it safe and
bounded:

- **Advance lease.** A replica must hold a per-run lease (`team_runs.advance_claimed_at`)
  to advance a run. The lease expires after 120 seconds, so a crashed replica never
  strands a run, and a holder whose lease was taken over cannot release the new holder's
  lease. A run whose current step is still working is skipped with two reads, without
  taking the lease.
- **Step-start retry window.** When the next step cannot be started because of a server
  error, the finished step stays `succeeded` and the next tick retries. After 300 seconds
  since the finished step the run fails with "could not start step N". A step held back
  by its agent's `maxExecutionsPerHour` (429) or the licence's daily execution limit (402)
  waits the same way for up to 65 minutes, because those limits clear by themselves. Any
  other client-class refusal (access lost, harness unavailable) fails the run immediately.
- **Interrupted starts.** When the API stops between creating a run and its first step, or
  between a step and the worker that auto-launch starts for it, the loop finishes the start
  once it is 120 seconds old. The limits and the retry window above apply. A run from a work
  contract is started again by the work dispatcher instead.
- **Model overrides.** A step's model override, else the team's, is recorded with the step
  execution and applied when the worker fetches its context, so the step runs (and the
  provider access check covers) the overridden model. Native-team subagents get their
  step's override the same way.
- **Stale queue claims.** A queue item that is `running` but has no run attached for more
  than 600 seconds (for example the API died between claiming and creating the run)
  returns to `pending` with the error "start interrupted; re-queued". The run and the
  item's link to it are written together, so such an item never has a run somewhere.
- **Outcomes.** The team-run loop only ends a run (`team_runs.outcome_due_at`). A loop of
  its own, also every 2 seconds, then decides the delivery, updates the source issue and
  closes the queue item. So the item of a run that just ended can still say `running` for a
  few seconds. While the code host does not answer, the item stays `running` and the loop
  tries again, for at most one hour after the run ended. Then the item is closed with the
  run's result and the issue is left as it is; the API log says "giving up on outcome side
  effects". Correct the labels by hand in that case. When the connection is gone, or its
  owner lost access to it, the issue is left at once. With a completion policy the issue is
  updated separately, and `syncState` shows what is outstanding.
- **Cancel during a step start.** Cancelling a run (or its queue item, or deleting the
  team) asks the run's live executions to stop again after the run is marked cancelled.
  A step start checks the run again after creating its execution and, if the run ended
  meanwhile, stops that execution and closes the step itself. Either that later sweep or
  the check catches every step started during a cancel.
- **Rerun.** `POST /api/v1/executions/{id}/rerun` replays one terminal execution. It
  returns 409 for a team step (an execution with a team run or team context), because
  replaying it would hand the team's connections, mappings and subagents to anyone who
  can view the execution. Rerun the whole team run instead with
  `POST /api/v1/team-runs/{run_id}/rerun`: it starts a new run (201) from the original
  run's input and definition snapshot, with `rerunOf` set to the original run. The same
  `Idempotency-Key` header returns the run it already started (200). Only a
  terminal run (`succeeded`, `failed` or `cancelled`) can be rerun; an active run, or one
  without a definition snapshot, is refused with 409. It needs `executions:create` and use
  access to the team, and the same preflight as a new run; `autoApprove` is dropped unless
  the caller holds `approvals:decide`.
  Once the queue item succeeds, rerunning any of its attempts returns 409,
  including when the team approves its own writes. Create a new work item for
  another delivery. It needs its own review decisions, checks and receipts.
- **Recovery hold.** A queue item whose attempt wrote to GitHub or GitLab under a
  completion policy and did not complete is held (`team_queue_items.recovery_hold`), from
  the first write the worker records. The statements that claim, retry or requeue an item
  refuse a held one, and so does the rerun of that run. The hold lifts only through one
  recorded resolution per attempt, made after a fresh read of the code host: the existing
  pull request is accepted as the delivery (on GitLab only with the qualified project
  profile), or its absence is confirmed. A person with manage access can also close
  an attempt without a verification; the item then stays held and starts nothing unless
  an absence is confirmed later. See ADR 0019:
  [recovery](../decisions/0019-github-completion.md#recovery-after-a-github-write-663) and
  [both code hosts](../decisions/0019-github-completion.md#holds-and-recovery-on-both-code-hosts-702).

## Current limitations

- Connections are attached per **agent**; `connectionIds` on the team adds shared ones.
- Pipeline steps are sequential and native subagents are not parallel ORBIT executions;
  use `workflow` mode for parallel steps. Parallel workflow steps do not share a workspace.
- Inbound webhook verification is still pending.
- GitHub/GitLab writes require a token and may require approvals depending on autonomy.
