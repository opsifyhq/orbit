# Start work

Start work (`/work`) is where you hand a task to an agent or an agent team. You choose who
does the work, describe the task, decide whether it runs now or on a schedule, pick where
it runs, and see what happens afterwards. Open it with the **Start work** button in the
sidebar, or find it in the command palette. You need the `executions:create` permission and
use access to the agent or team.

The page shows one section at a time (Who, What, When, Where, Then). The section list shows
a summary of each choice and marks what is missing. On a phone the sections are a row of
steps and the action button stays at the bottom of the screen.

What you fill in is kept while the browser tab is open. You can leave the page, for
example to create an agent or a notification, and find the task and your choices again
when you come back. The form is emptied once the work has started. **Guided setup**
opens in a dialog: closing it after you typed something asks "Close guided setup?" first.

## Read your first GitHub issue

Choose **Read a GitHub issue** from Start work. Paste a github.com issue URL,
select a GitHub connection and confirm the repository and number. Ask an
administrator for a connection scoped to that repository with read-only Issues
access. The first run creates a reusable Observe agent with only `issues.get`.
If you lack agent creation rights, ask an administrator to create the reader
and grant you use access. You need permission to start and view runs.

A mock worker retrieves the title, state and comment count directly from GitHub.
No model subscription or provider permission is needed. A missing worker or
connection leaves the target in this browser tab while you fix setup. The worker
checks the repository allowlist and tool policy again. An approval requirement
blocks this shortcut. Use the source link to read the full issue and **View run
history** to inspect the execution. Keep private repository details within the
appropriate access team.

## Read your first GitLab issue

**Read a GitLab issue** does the same for GitLab. Select a GitLab connection first:
the page shows the instance the connection points at and reads an issue link only
from that instance (`<instance>/<group>/<project>/-/issues/<number>`), never from
another host. Where people reach GitLab at another address than the connection's,
enter the issue as `group/project#42`, or set the connection's `cloneBaseUrl` to
that address. A connection without a `baseUrl` reads nothing: no public host stands
in for your instance. The first run creates an Observe agent with only `issues.get` for
that connection. A mock worker reads the title and state with one request to your
instance; pushes, comments and merge requests are not requested. A connection with
`allowedProjects` reads only those projects.

## Choose who does the work

To pick the executor, open **Who** and choose **One agent** or **An agent team**. Then pick
a card. Agents that are Active or Draft are offered, and a Draft agent carries a "Draft"
badge: you can run it by hand, but its schedules only fire once it is activated. Each
agent card shows its harness (or "Any harness") and autonomy level. Archived and Paused
agents are not offered.

## Describe the task

To describe the work, open **What** and fill in:

- **Task** (required): the outcome you want, as you would describe it to a colleague.
- **Name** (optional): shown in the executions list instead of the agent name.
- **Repository** (optional, `owner/repo`): checked out into the workspace when the agent
  has a GitHub or GitLab connector that allows it. If the agent has no connector, Start
  work warns that the repository will not be checked out.

For a schedule, only **Task** is shown; it is sent to the agent every time the schedule
fires.

## Run now or on a schedule

Open **When** and choose one of these:

- **Now**: runs once, as soon as you start it.
- **On a schedule**: repeats. This page schedules agents only, so the option is disabled
  for an agent team ("Schedules are set per agent, not per team"). Teams have schedules
  too: add one in the team's **Triggers** section (see
  [Scheduled runs](agent-teams.md#scheduled-runs)).
- **On an event** and **From a connector** are shown disabled ("Not available yet").
  Event and webhook triggers can be saved on an agent, but nothing fires them yet; see
  [Agents](agents.md#triggers).

To set a schedule, choose how often it **Repeats** (Minutes, Hourly, Daily, Weekly, Monthly
or Custom) and fill in the matching fields, or choose Custom and enter a **Cron
expression** with five fields (minute, hour, day of month, month, day of week), for
example `0 9 * * 1-5`. The **Time zone** starts as your browser's time zone; UTC is used
when it is empty. The page refuses an invalid cron expression.

The button then reads **Create schedule**. It adds a schedule trigger (cron, time zone and
this task) to the agent by saving a new version of the agent, the same thing Agent Studio
does, and opens the agent page. Nothing runs until the schedule next fires. To change or
remove the schedule later, edit the agent's Triggers in Agent Studio.

A schedule fires only while the agent is **Active**, and skips a tick when the agent is
already at its concurrent-run limit. After five consecutive failures to start a run, ORBIT
disables the trigger. A schedule runs on the agent's own harness or the installation
default harness, so set one under **Settings → General → Default harness**
([Settings](settings.md)) if the agent has none; Start work refuses to create the schedule
otherwise. If a schedule does not run, see
[A schedule never fires](troubleshooting.md#a-schedule-never-fires).

## Choose where it runs

For a run you start now, open **Where**:

- **Placement**: **Anywhere**, **Local**, **Docker** or **Kubernetes**. This says which
  kind of worker may take the run. "Anywhere" leaves the agent's own placement in charge.
- **Harness**: **Agent default** (the agent's own harness, or the installation default),
  or a specific harness. A harness that is not available is disabled. A harness stored on
  an older agent is its default, not a lock: the harness you pick here wins for this run.

Below the harness, the page tells you whether a matching worker is online. If none is, it
lists the worker setups for that harness, or offers **Create setup**. When you start
the work and no matching worker is online, Start work reuses an enabled profile for that
harness that covers the agent, or creates one named "Auto: <harness>", enables it and
launches it. If it cannot start a worker, the run stays queued until one connects; see
[Workers](worker-profiles.md#workers-page) and
[A run stays Queued](troubleshooting.md#a-run-stays-queued). For a schedule this section only explains that
runs go to any free worker. For an agent team only the harness choice is sent, not the
placement.

## Notifications and options

Open **Then** to see what happens afterwards:

- The enabled [notifications](outputs.md) that apply to the chosen agent or team, with the links
  **New notification** and **Manage** (**View all** when you cannot change them). Notifications are set up on the Notifications page, not here.
- Start work does not offer auto-approve or keeping the agent running. Whether writes
  need approval follows the agent's autonomy level ([Approvals](approvals.md)); each piece
  of work runs once and then stops. People who can decide approvals can auto-approve a
  team run from the "Run <team>" dialog on the team page.

## Start

Choose **Start work**. For an agent, ORBIT creates an execution and opens its live
timeline ([Executions](executions.md)). Pressing the button twice, or retrying after a
network error, returns the first run because the page sends an idempotency key. For an
agent team, ORBIT starts a team run and opens its page.

If something is missing, the page shows "Fix before starting" in each section that needs
attention. If ORBIT refuses the start, "The work was not started" stays at the top of the
page with the reason, **Try again** and **Dismiss**. When the agent is already at its
limit of runs at a time, the page shows the run that is in the way.

## API

- `POST /api/v1/agents/{agent_id}/executions`: body `task`, `name`, `payload`,
  `harness` (`harnessOverride` is an older name), `placement` and `idempotencyKey`. A
  placement other than `auto`, `local`, `docker` or `kubernetes` is a validation error.
- `POST /api/v1/agent-teams/{team_id}/runs`: body `task`, `payload`, `autoApprove`,
  `harness` (`harnessOverride` is accepted as an alias) and `idempotencyKey`.
- `PATCH /api/v1/agents/{agent_id}` with `expectedVersion`: how a schedule is added.
- `POST /api/v1/worker-profiles`, `.../{id}/enable` and `.../{id}/launch`: used for the
  automatic worker.
