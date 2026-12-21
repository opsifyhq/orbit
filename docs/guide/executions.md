# Executions

Executions is the record of every time an agent ran: what it was asked, what happened
while it ran, and what it returned. Use the list to find a run and the execution page to
follow it live, read its output, cancel it or run it again. Agent team runs have their own
pages. You need `executions:read` to see runs, `executions:create` to run again and
`executions:cancel` to cancel.

## Find an execution

A finished standalone run also has **Follow up** next to **Run again**: ask a new question
with the previous output passed as `payload.previousOutput` and the harness session resumed
when the agent supports resume. Team-step executions keep their **Open team run** action
instead, because a step's context belongs to its team run.

To find a run, open **Executions** in the sidebar. The **Execution status** switch groups
every status into one filter:

| Filter | Statuses it shows |
|---|---|
| All | every status |
| In flight | `queued`, `dispatched`, `running` |
| Needs approval | `awaiting_approval` |
| Succeeded | `succeeded` |
| Failed | `failed`, `timed_out` |
| Cancelled | `cancelled`, `rejected` |

The Overview tiles link to the same groups. The **Show** menu chooses **Current**,
**Archived** or **Current and archived**. The filter and the menu are kept in the page
address, so you can bookmark a filtered view. Runs that belong to a team run are grouped
under an "Agent team run" header that links to the team run. The list loads the latest 50
runs and shows "Showing the latest N of M"; choose **Load older** for more.

## Follow and read one execution

Open a run to see its page. A run on the mock harness says "Simulated, no model was
called" at the top: its status and token counts show that ORBIT works end to end, not
what an agent would do. While the run is active the **timeline** updates live, and
the page shows the status, the agent, the task and when it started. Once there is a
result, the **Output** leads; for a run that ended without one (a timeout or a
cancellation), the card shows "Last message from the agent". Other cards are **Input**,
**Error detail** and a details list: Trigger, Harness, Model, Duration, Tokens (in and
out), Created, Started, Finished, Timeout, Worker, Session and Idempotency key.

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

To narrow the timeline:

- **Event detail**: **Story** shows the key events; **Everything** shows all of them.
- **Event type**: All, Messages/output, Tool calls, Approvals, Errors, System/lifecycle.
- **Tool or action**: search by name, capability or connector. **Effect**, shown when the
  run has tool calls: All effects, Read, Write or External side effect.
- **Follow new events** keeps the view at the latest event, and **Group repeated tool
  calls** collapses repeats. The filters stay in the page address.

A run in `awaiting_approval` shows "Paused: waiting for approval" with **Approve** and
**Reject** ([Approvals](approvals.md)). A `queued` run shows "Waiting for a worker" and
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
task, input and harness and opens it. Only finished runs can be run again. A step of an
agent team run cannot be run again on its own (409); the page shows **Open team run**
instead, and you start a new team run from the team.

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

**Agent teams → Team runs** (`/agent-teams/runs`) lists team runs with a filter field
(task, team or status) and a **Show runs** switch: Active, Archived or All. A team run
page shows the task, the team, repository, start and finish times and "Auto-approved" when
the run was started with auto-approve. Under **Steps** it shows "N of M steps done", each
step with its agent, status, duration and an **Open execution** link; the first step is
marked "Primary". Steps that have not started show "Up next". If a team run failed, the
page shows "The run failed" with the error.

While a team run is running, its page has **Stop run** (needs `executions:cancel` and use
of the team). After you confirm, the run ends as cancelled, its running step executions
are cancelled, and steps that have not started do not run. The page then shows "The run
was stopped".

## API

- `GET /api/v1/executions`: query `status` (one or comma-separated, for example
  `failed,timed_out`), `agentId`, `archived`, `limit`, `cursor`.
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

Open a run and expand **Version IDs and digests** to compare the resolved agent
and subagent versions, skill hashes, policy IDs and digest, model and worker
profile across runs. **Unknown** means the worker or platform did not establish
the value. The record captures the first resolved context per dispatch attempt.
It cannot prove which binary ran or what a remote service did. The CLI warning
means a direct token was injected. Use broker-only profiles for governed writes.
Older executions and work that never reached dispatch have no manifest.
