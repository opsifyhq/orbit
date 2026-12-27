# Executions

Executions is the record of every time an agent ran: what it was asked, what happened
while it ran, and what it returned. Use the list to find a run and the execution page to
follow it live, read its output, cancel it or run it again. Agent team runs have their own
tab, **Team runs**, and so do [schedules](#schedules). The starter is shown by name to people
who may see people (`members:read`). You need `executions:read` to see runs, `executions:create` to run again and
`executions:cancel` to cancel. Both also take more than read access to the agent: if you may
only look at it, the page says who can in place of the buttons.

## Find an execution

To find a run, open **Executions** in the sidebar. The **Execution status** switch groups
every status, and each run is in exactly one group:

| Filter | Runs it shows |
|---|---|
| All | every status |
| Queued | `queued`: no worker has taken it yet |
| Running | `dispatched` or `running`, and not waiting for a person |
| Waiting for approval | a run with an approval request nobody has answered |
| Succeeded | `succeeded` |
| Failed | `failed`, `timed_out` |
| Cancelled | `cancelled`, `rejected` |

A run that waits for a person keeps the status `running` in the API and carries
`waitingForApproval`. Older links with `?status=active` still show everything that has not
finished.

Beside it you can filter by text (the agent's name, the run's name, the task, or what its
actions were aimed at, such as `example/docs` or `example/docs #42`), by
**Period** (when the run was created) and by agent. **Show** chooses **Current**,
**Archived** or **Current and archived**. All of it is kept in the page address, so you can
bookmark a filtered view. The Overview counts running, queued and waiting runs apart, and
each tile opens the list of exactly the runs it counts. Targets are kept for runs from the
version that added this filter on.

With a run's ID, from its **Technical details**, a log or a colleague, paste it into the
same field or into the search at the top of the sidebar (⌘K or Ctrl+K), which opens the
run. Times on the pages name their time zone, which is your browser's.

A run can succeed although something it asked for did not happen. The row then carries a
marker, which the run's own page and the Overview show too:

- **An action was not done** (`actionNotDone`): an action was refused, rejected or not
  answered in time, or it failed and changed nothing. An action that failed and worked
  when the agent tried it again does not count.
- **An action is not confirmed** (`actionUnknown`): ORBIT sent a write and got no usable
  answer, so nobody can say from here whether it was applied. See
  [An action is not confirmed](troubleshooting.md#an-action-is-not-confirmed).

Runs that ended before these were recorded do not show them, and a failed write in such a
run reads "Not done" although it may have been applied.

Runs that belong to a team run are grouped under a header that links to the team run. The
list loads the latest 50 runs and shows "Showing the latest N of M"; choose **Load older**
for more.

## Schedules

**Executions → Schedules** (`/schedules`) lists every schedule of the agents and agent teams
you can see, the next one first: what it runs, how often and the next run. **Last run** opens
the latest run it started and shows that run's status. You need
`agents:read`. With `triggers:write` you can **Pause** a schedule here when it is yours or when
you manage the agent or team it runs. A schedule that a person made runs as that person, so only
its owner, a Manager of its team, an Owner or an Admin can **Resume** it. Pausing asks first. It stops new runs only: a run the schedule already started goes on, and
you cancel that on its own page.
Saving the agent or team does not resume a schedule that a person paused.

A schedule that is on while its agent is a draft, paused or archived shows **Skipped** with
the reason and no next run, because nothing would start. **New schedule** opens
[Start work](start-work.md#run-now-or-on-a-schedule) with the schedule chosen.

## Follow and read one execution

Open a run to see its page. The browser tab is named after the agent and the task. The
page is ordered by what you need first:

1. **Status and what to do next.** The header shows the status, the agent and when the
   run started. A run no worker has started yet reads "Created 5 minutes ago, waiting for
   a worker", not "Started". Notices follow: a run on the mock harness says "Simulated, no
   model was called", or that it will be while it waits (its status and token counts show that ORBIT works end to end, not
   what an agent would do), a waiting run says "Paused: waiting for approval", and a failed
   run says in plain words what happened and whether running it again will help.
2. **Output.** Once there is a result it leads the page. For a run that ended without one
   (a timeout or a cancellation), the card shows "Last message from the agent". While a
   run is still going, the live timeline comes first.
3. **Timeline.** What happened, in order.
4. **Technical details**, collapsed. It holds the worker, worker version and boot,
   heartbeat and lease, session, idempotency key, the execution ID, the
   [dispatch history](#dispatch-history) and the raw error.

Beside them, **Details** lists who or what started the run, the agent version it used, the decisions on
its approval requests and who took them (for people who decide approvals), Harness, Model, Duration, Tokens (in and out),
Created, Started, Finished and Timeout, and **Input** shows what the run was given.

A cancel, a run again or an approval decision that ORBIT refuses stays on the page with
the reason until you dismiss it.

A run that stored **typed artifacts** also has a **Stored artifacts** card. Open a row to
read the findings, inventory, report, plan or checks, and where it came from: the agent,
the team run and step, the responsibility's version, the work and attempt, and whether the content still has the digest
it was stored with. Content that does not is not shown, and a revoked artifact shows when
and why instead. It is text an agent wrote: ORBIT does not check that it is true, and it
does not load images the text points to. Artifacts are revoked through the API.

Artifacts are kept as long as their run, unless `ORBIT_ARTIFACT_RETENTION_DAYS` is set to
a number of days (Helm `platform.artifactRetentionDays`). Then the content of older ones is
removed once a day and the row shows **Expired**; where it came from and its digest stay.
Content of a run, team run or piece of work that has not ended is kept until it has.

A short run shows its timeline as it is. Once a run has more than 12 events, the timeline
gets a **Filters** button, the same on a phone and on a desktop. It opens:

- **Event detail**: **Story** shows the key events; **Everything** shows all of them.
- **Group repeats** collapses repeated tool calls.
- **Event type**: All, Messages/output, Tool calls, Approvals, Errors, System/lifecycle.
- **Tool or action**: search by name, capability or connector. **Effect**, shown when the
  run has tool calls: All effects, Read, Write or External side effect.

The filters stay in the page address. A live run also has **Follow**, which keeps the view
at the latest event. When the Story view leaves events out, the line under the timeline
says how many and offers **Show everything**.

One line above the timeline counts what the run did through its connections, for example
"Actions through ORBIT: 2 applied, 1 not done, 1 not confirmed." Reads are not counted
unless they failed. Compare it with what the agent says in its answer: a run that only
claims a change says "No outside change was made through ORBIT." In the timeline:

| The timeline says | What it means |
|---|---|
| the action, with **Allowed** or **Approved** | it was applied, by policy or after a person approved it |
| **Not done: ...** | nothing changed: it was refused before it was sent, or the other side refused it (a 4xx answer) |
| **Not confirmed: ...**, with **Unknown** | it was sent and the answer was lost or was an error (a timeout, a dropped connection, a 5xx), so it may have been applied |

A failed action names the connection it used, with a link when you may see that connection.
When the service refused the credential (401), the connection's last check shows as failed
in **Connections** too. Saving a new credential there clears it.

ORBIT never repeats a write by itself.

A run that waits for a person shows the status "Waiting for approval" and the notice
"Paused: waiting for approval". If you can decide approvals it has **Approve** and
**Reject**; if you cannot, it names who can ([Approvals](approvals.md)). The page reads
this from the run's events, because a worker keeps the run `running` while it waits. A `queued` run shows "Waiting for a worker" and
what kind of worker it needs, with a link to **Workers**. A queued run under a
completion policy that no online worker may take shows "No worker may take this run":
it waits for a worker that keeps the code host's credential out of the agent's reach
(`requiredGuarantees` on the execution; see
[Agent teams](agent-teams.md#readiness)). What to do about a run that stays queued is in
[A run stays Queued](troubleshooting.md#a-run-stays-queued).

## Cancel or run again

To stop an active run, choose **Cancel** and confirm "Cancel execution". A run that is
still queued is cancelled at once; for a running run the harness is told to stop, and work
already done is not rolled back.

To repeat a finished run, choose **Run again**. ORBIT queues a new execution with the same
task, input and harness and opens it. When the run changed something through a connection,
or may have (**Not confirmed**), ORBIT asks first and names that action and its target,
because the new run can do it a second time. Only finished runs can be run again. A step of an
agent team run cannot be run again on its own (409); its page keeps **Open team run**, and you start a new team run from the team.

A finished standalone run also has **Follow up** next to **Run again**: ask a new question
with the previous output passed as `payload.previousOutput` and the harness session resumed
when the agent supports resume. The dialog opens on the task field and keeps the harness
of the run it continues; it asks for a harness only when no worker for that harness is
online, or when you choose **Change harness**. The new run's page says "This run
continues an earlier one" with a link back, and the earlier run says "A later run continued
this one" with a link forward. ORBIT keeps the earlier run's ID with the follow-up
(`input.continues`), so the new run always links back. The earlier run finds the later one
among the agent's 50 newest runs. Runs from before ORBIT kept this ID are matched by the
harness session they share. Team-step executions keep their **Open team run** action
instead, because a step's context belongs to its team run.

## Statuses and retention

A run moves from `queued` (waiting for a worker) to `dispatched` (a worker took it), then
`running`, and ends as `succeeded`, `failed`, `timed_out`, `cancelled` or `rejected`.
`awaiting_approval` remains a valid in-flight state for older and imported runs, and the
reapers and in-flight metrics still cover it; current workers wait for an approval while the
run stays `running`, with the wait added to its timeout clock. Nothing in the current API or
worker sets `rejected`; the Cancelled filter includes it. An approval whose run has already
ended is expired and cannot be decided (409).

- `timed_out`: the run was still running when its time limit passed. The clock starts when
  the harness reports `running`, so checkout and worker start-up do not count, and time
  spent waiting for an approval is added. Raise the timeout in Agent Studio ("Run limits")
  or give the agent a smaller task.
- `worker_lost` (a `failed` run): the worker running it stopped sending heartbeats for 90
  seconds, restarted with a newer boot id while the run was still active, or its pod/node
  disappeared, so the outcome is unknown. Check whether it changed anything before running
  it again.
- `worker_oom` (a `failed` run): the container runtime OOM-killed the worker. Raise the
  memory limit on its worker setup, then check for side effects before running it again.
- `worker_evicted` (a `failed` run): the cluster evicted the worker pod (node pressure, a
  drain or preemption). The run did not finish; check for side effects before rerunning.
- `worker_exited` (a `failed` run): the worker container exited non-zero. Its logs on the
  Workers page say more.
- `harness_unresponsive` (a `failed` run): the worker is still sending its own heartbeats
  but stopped reporting this run for 90 seconds, so the harness may be hung. Check for side
  effects before running it again.
- `worker_did_not_start` (a `failed` run): a worker took the run but never started it.
  ORBIT ends it after 10 minutes without activity, or one minute after you cancel it. The
  worker's logs on the Workers page usually say why, for example a worker older than the
  platform. A launched worker whose container never started (its image could not be pulled,
  or its container config is invalid) ends the runs waiting for it the same way straight
  away. Nothing ran, so a team queue item is retried as usual.

When the runtime reports them, a run ended by `worker_oom`, `worker_evicted`, `worker_exited`
or `worker_lost` also shows the worker/pod name, exit code, restart count and termination
time under the error. None of these are rerun automatically — the worker may already have
changed something — and the team step, team run and queue item end with the run. Each one is
written to the audit log (`worker.oom_killed`, `worker.evicted`, `worker.exited`,
`execution.worker_lost`).

ORBIT archives finished executions, team runs and worker launches older than
`ORBIT_ARCHIVE_AFTER_DAYS` (30 by default; Helm `platform.archiveAfterDays`; a value of 0
turns it off). History is kept: archived runs leave the default list and appear under
**Show → Archived**.

## Grouping

The Executions list keeps team-run steps together and collapses repeated **scheduled**
runs per trigger/agent into one header. Expand a scheduled group to inspect individual
runs; the header shows the latest status and the number of runs in the group. Team runs
remain expanded by default and can be collapsed.

## Team runs

**Executions → Team runs** (`/agent-teams/runs`) lists team runs with a filter field
(task, team or status) and a **Show runs** switch: Not archived, Archived or All. A team run
page leads with the team's **Result**: the output of the run, as the last step returned
it. While the run is going it shows "Result so far" from the last step that finished, and
says which step that is. Below it the page shows the task, the team, repository, created,
start and finish times and "Auto-approved" when the run was started with auto-approve. Under **Steps** it shows "N of M steps done", each
step with its agent, status, duration and an **Open execution** link; the first step is
marked "Primary". Steps that have not started show "Up next". If a team run failed, the
page shows "The run failed" with the error.

When a step asks for an approval, the team run, that step and the list read **Waiting for
approval**, and the page says which step is paused, with **Open the step**. The step's own
page has **Open team run** while it is active and after it ended, and the request in
**Approvals** links to the team run too.

While a team run is running, its page has **Stop run** (needs `executions:cancel` and use
of the team). After you confirm, the run ends as cancelled, its running step executions
are cancelled, and steps that have not started do not run. The page then shows "The run
was stopped".

## API

- `GET /api/v1/executions`: query `status` (one or comma-separated, for example
  `failed,timed_out`), `agentId`, `archived`, `q` (text in the agent's name, the run's name,
  the task or the target of an action; or a run's ID, from its first 8 characters), `since`
  and `until` (when the run was created), `waiting` (`true`: only runs that wait for a
  person), `limit`, `cursor`.
- `GET /api/v1/executions/{id}`, `.../events` (query `afterSeq`, `kind`, `tool`, `q`,
  `limit`) and `.../events/stream` (server-sent events).
- `POST /api/v1/executions/{id}/cancel`, `POST /api/v1/executions/{id}/rerun`.
- `GET /api/v1/executions/{id}/artifacts`, `GET /api/v1/artifacts/{id}` (with its
  content) and `POST /api/v1/artifacts/{id}/revoke` with a `reason`, which removes the
  content and cannot be undone.
- `GET /api/v1/team-runs` (query `teamId`, `archived`, `q`, `limit`, `cursor`): returns
  `{ items, nextCursor, total }`; pass `nextCursor` back for older runs.
  `GET /api/v1/team-runs/{id}` returns one run with its steps.
- `POST /api/v1/team-runs/{id}/cancel`: stops a running team run. Its live execution is
  asked to stop and the run's queue item, if any, is cancelled. Deleting an agent team
  does the same for all of its runs.

## Dispatch history

Open a run, expand **Technical details** and then **Version IDs and digests** to compare the resolved agent
and subagent versions, skill hashes, policy IDs and digest, model and worker
setup across runs. **Not recorded** means the worker or platform did not establish
the value. The record captures the first resolved context per dispatch attempt.
It cannot prove which binary ran or what a remote service did. The CLI warning
means a direct token was injected. Use broker-only worker setups for governed writes.
Older executions and work that never reached dispatch have no manifest.
