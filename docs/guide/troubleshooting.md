# Troubleshooting

Each section names a problem, shows what you see on screen, says why it happens and what
to do. The quoted texts are the ones ORBIT shows. If a word is new, look it up in
[Words ORBIT uses](glossary.md).

## A run stays Queued

**What you see.** The execution page shows a notice. If you can manage workers, it has a
button for the next step: **Open Workers**, **Add a worker** or **Start its worker**. Its
title is one of these:

| Title | Text under it |
|---|---|
| "Waiting for a worker" | "It needs a ... worker." followed by "No workers are online." (and whom to ask, when your role cannot add workers), or "None of the N online workers can run it", or "N matching workers are online and busy; it starts when a slot frees up", or "1 matching worker was last seen 40 seconds ago" when a worker has room or does not report its limit. |
| "No worker has the tools this run needs" | The command-line tools the online workers lack. |
| "No worker may take this run" | Why no online worker may take work under the team's completion policy. |

**Why.** A run needs a worker that offers its harness. The notice tells you which case
you have:

- **No worker for the harness.** The quick-start worker offers only the mock harness. A
  run that asks for OpenCode, Pi or Claude Code waits until a worker with that harness is
  online.
- **All workers are busy.** A worker runs a fixed number of executions at a time (four
  by default, `ORBIT_WORKER_CONCURRENCY` on the worker). The run starts when a slot is
  free. The notice says "busy" only when no matching worker has a free slot.
- **The worker went away.** A worker counts as online for a minute after its last report.
  When the notice says when it was last seen and that time keeps growing, the worker has
  stopped: look at it in **Workers**.
- **A tool is missing.** The agent or one of its skills names a command-line tool that no
  matching worker reported.
- **The worker may not take this agent.** A worker setup limited to selected agents takes
  only those. A setup with an owning access team takes only agents that are visible to the
  whole organization or owned by that team.
  The notice says "does not take runs of this agent" when the setup is disabled or limited to
  other agents. It does not compare access teams: check those yourself, as in step 5.

The agent's own limit on concurrent runs does not make a run wait. See the note below.

**What to do.**

1. Read the notice on the execution page. It names the harness, the placement and the
   tools the run needs.
2. Open **Workers**. **Live workers** lists each online worker with its harnesses and
   tools. **Settings → Workers → Harnesses** names under **Ready here** the harnesses an online worker
   offers; with no worker online it lists what ORBIT supports and says so.
3. No worker for the harness: launch a worker setup for it, or create one with **Add a
   worker** (**Advanced setup** opens the full form). See [Get a worker for a real harness](first-real-run.md#3-get-a-worker-for-a-real-harness).
4. A tool is missing: add it to the worker setup under "Extra command-line tools". See
   [Required tools](worker-profiles.md#required-tools).
5. The worker is online but does not take the run: compare the agent's owner team and
   visibility with the setup's. See [Team scoping](worker-profiles.md#team-scoping).
6. "No worker may take this run": see [Readiness](agent-teams.md#readiness).

**Note: the agent's limits refuse a run, they do not queue it.** When an agent already
runs as many executions as **Concurrent runs** allows (Agent Studio, **Autonomy and
limits → Run limits**), a new manual run is refused. ORBIT shows **This run was not
started** with a sentence such as "Notes Keeper runs one execution at a time, and one has
not finished yet.", and a link to the run in the way. The API message is "agent already
has N active execution(s); maxConcurrentExecutions is M". At the **Runs per hour** limit the message
is "agent execution quota reached (N/hour)". A schedule skips that tick. Wait for a run
to end, or raise the limit.

A run that no online worker can take does not count, so it does not keep the agent from
starting another. At most 10 such runs may wait per agent. When a worker comes online they
start in order, never more at a time than **Concurrent runs** allows.

## The model key is refused

**What you see.** After **Test connection**, the provider shows **Test failed** with
"The endpoint rejected the credential (HTTP 401)." (or 403) and "Check the credential."

**Why.** The endpoint did not accept the stored credential. Common causes: the key was
mistyped, revoked or expired, it belongs to another account, or the **Base URL** points
at a different service than the key is for.

**What to do.**

1. Open the provider, choose **Edit** and enter the key again under **Credential**. The
   field is write-only, so you cannot read the stored key back.
2. Check the **Base URL**. If you change it, ORBIT asks for the key again ("The base URL
   changed, so enter the credential again."). The API refuses the save otherwise with
   "re-enter the API key when changing the base URL". ORBIT never sends an old key to a
   new address.
3. Choose **Test connection** again.

Other cases:

- **The test passes but the run fails.** The test only asks for the model list. A key can
  list models and still be refused for one model. The run then fails and the timeline shows
  the harness's error. Check the model name on the agent and what the key may use.
- **A harness-managed provider.** ORBIT holds no key and cannot test it. The harness signs
  in with what the worker was given: an auth secret for OpenCode or Pi, a variable set for
  Claude Code. Renew that sign-in and relaunch the worker. See
  [Get a worker for a real harness](first-real-run.md#3-get-a-worker-for-a-real-harness).
- **The provider is disabled.** Runs of agents that use it fail until it is enabled again.

## A write is denied

**What you see.** The execution timeline shows "Refused: ..." with the action and a
**Blocked** badge. The line under it gives the reason, for example "Denied by
autonomy/capability policy." The agent itself gets the answer "capability '...' is not
allowed by policy" and usually says so in its result.

**Why.** ORBIT decides every outside action. The agent's instructions cannot change the
decision. A write is denied for one of three reasons:

- **Permission level.** At autonomy level 1 (Observe) and 2 (Recommend) every write and
  every outside side effect is denied. No approval is asked and an approver cannot
  override it.
- **The capability is not allowed.** The agent may use only the capabilities that the
  connection allows and that are ticked for the agent. A capability that is not ticked is
  denied at every level, reads too.
- **A tool policy rule.** A [tool policy](tool-policies.md) rule with the action `deny`
  matched the call. The rule's own reason is shown when it has one.

**What to do.**

1. Open the agent, choose **Edit** and go to **Autonomy and limits**. For writes that a
   person approves, set the level to 3 (Prepare). For writes without approval, set 4
   (Autonomous). See [Autonomy](agents.md#autonomy).
2. In **Connectors and skills**, check that the connection is bound and that the
   capability is ticked under "Allowed capabilities". Check the connection's own
   **Capabilities** section too. See
   [Use a connection in an agent](connections.md#use-a-connection-in-an-agent).
3. If both are right, a tool policy rule denies the call. Tool policies have no screen.
   **API only:** list them with `GET /api/v1/tool-policies`; see
   [Tool policies](tool-policies.md).
4. Save and run again. A running execution keeps the agent version it started with.

An agent team can set one autonomy level for all its steps. See
[Team autonomy](agent-teams.md#team-autonomy).

## An action is not confirmed

**What you see.** The run, its row in **Executions** and the Overview say **An action is not
confirmed**. The timeline shows "Not confirmed: ..." with the action, its target and an
**Unknown** badge. If a person approved the action, **Recent decisions** on **Approvals**
says "Approved, not confirmed".

**Why.** ORBIT sent the write and got no usable answer: the connection dropped, the time ran
out, or the other side answered with a server error (5xx). The change may exist all the
same. ORBIT does not guess and does not send it again.

**What to do.**

1. Open the target the timeline names, for example the issue in GitHub.
2. Look for the change: the comment, the pull request, the message.
3. If it is there, nothing is left to do. The marker stays on the run as a record.
4. If it is not there, choose **Run again**. ORBIT names the action once more and asks
   before it starts the new run.

A queue item of an agent team is held after such a write until somebody settles it; see
[Recover a queue item](agent-teams.md#recover-a-queue-item).

## An approval expired

**What you see.** On **Approvals**, the card says "Expired ...; the action was refused"
and both buttons are disabled. The execution timeline shows "Nobody decided in time: ..."
and then "Not done: ..." with "It needed approval and nobody decided in time." Deciding
through the API answers `409` with "approval expired".

**Why.** A request waits for a decision for 15 minutes, unless this installation sets another
time. After that it expires and
counts like a rejection: the action is refused, and the agent cannot ask for the same
action again in that run. A request also ends when its run ends or is cancelled. Those
show as **Withdrawn**.

**What to do.**

1. Open the run from the card (**Open the run**) and see how it ended. Many agents stop
   when a write is refused.
2. When the run has finished, choose **Run again** on the execution page and decide the
   new request in time. A step of an agent team run cannot be run again on its own: start
   a new team run.
3. To hear about requests sooner, keep **Approvals** open. **Review** in the sidebar
   shows how many requests and proposed changes wait.

Who may decide, and how to require a second person, is in
[Approvals](approvals.md#who-can-decide).

## A schedule never fires

**What you see.** No new executions appear for the agent. A skipped tick starts no run. For
people with `audit:read` it is in the **Audit log** as `trigger.skipped`, with the reason.
**Executions → Schedules** and the **Triggers** card on the agent's page show each schedule
with its next run, "Paused", or "Skipped" while the agent is not Active.

**Why, and what to do.** Check these in order:

1. **The agent is not Active.** Schedules fire only for an Active agent. A Draft agent's
   page says "Its triggers only fire once it is active." Activate or resume the agent.
2. **No harness.** A schedule runs on the agent's own harness or on the installation
   default. Start work does not create the schedule without one: "This agent has no harness
   and no default is set." Someone who may change settings (`settings:write`) chooses it
   there, and ORBIT keeps the choice as the default. If the default is removed later, each
   tick is skipped with the reason `no_harness`. Set **Harness** under **Settings → General →
   Installation default harness**; see [Settings](settings.md#general).
3. **The schedule is paused.** A person paused it, or ORBIT did after five failures in a
   row to start a run. Both show as "Paused". A run fails to start when, for example, the
   schedule's owner lost access to the agent, a connection or the provider. Fix the cause
   first. Then choose **Resume** on **Executions → Schedules** (needs `triggers:write`), or
   send `PATCH /api/v1/triggers/{trigger_id}` with the body `{"enabled": true}`. That also
   resets the failure count. Saving a new version of the agent does the same, but not for a
   schedule that a person paused.
4. **The agent is at a limit.** A tick is skipped when the agent already runs its maximum
   number of concurrent runs, used up its runs per hour, or still has the schedule's previous
   run waiting as Queued. A license can also limit the runs per day.
5. **The harness is not available.** A tick is skipped while the harness is disabled.
6. **The run started but is Queued.** Then the schedule works and no worker takes the
   run. See [A run stays Queued](#a-run-stays-queued).
7. **It is an event or webhook trigger.** These can be saved, but nothing fires them yet.

Skipped ticks are counted in the metric `orbit_scheduler_triggers_skipped_total` with the
reason; see [Metrics](../development/observability.md). The API log has a line for a tick
skipped for a missing or unavailable harness. The rules for schedules are in
[Triggers](agents.md#triggers). Team schedules follow
[Scheduled runs](agent-teams.md#scheduled-runs).

## An address is refused by the outbound policy

**What you see.** After **Test connection** on a provider: "ORBIT's outbound policy does
not allow this address." and "Ask an administrator to allow the host, or use another base
URL." Other tests and the API show the short form `endpoint refused (blocked)`. In
allowlist mode the text is `endpoint refused (not_listed)`.

When you save a connection with such an address, the field shows the longer text:
"ORBIT is not allowed to connect to this address (a loopback, link-local, metadata or
reserved address)." In allowlist mode, saving a provider or a connection shows "ORBIT is not
allowed to connect to this host: it is not on this installation's list of allowed hosts."

**Why.** ORBIT calls addresses that people type in: model endpoints, connection tests,
notification webhooks and GitHub or GitLab base URLs. An address policy keeps those calls
away from internal services:

| Address | Default | Can it be allowed? |
|---|---|---|
| Loopback (`localhost`, `127.0.0.0/8`, `::1`) and link-local | refused | yes, with `ORBIT_OUTBOUND_ALLOWED_HOSTS` |
| Private ranges (for example `10.0.0.0/8`, `192.168.0.0/16`) | allowed | refuse them with `ORBIT_OUTBOUND_ALLOW_PRIVATE=false` |
| Cloud metadata addresses, multicast, reserved ranges | refused | never |
| Any host, when `ORBIT_OUTBOUND_MODE=allowlist` | refused unless listed | yes, list it in `ORBIT_OUTBOUND_ALLOWED_HOSTS` |

The most common case is a model server on the same machine as ORBIT, reached as
`localhost`.

**What to do.** This is a setting of the installation, so ask whoever operates ORBIT:

1. Add the host to `ORBIT_OUTBOUND_ALLOWED_HOSTS` on the API. The value is a
   comma-separated list of host names, addresses or ranges, for example
   `localhost,models.example.com,10.20.0.0/16`. With Helm, set `outbound.allowedHosts`.
2. Restart the API.
3. Run the test again.

Do not expect a way around the "never" row. The full rules are in
[Outbound network policy](providers.md#outbound-network-policy).
