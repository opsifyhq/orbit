# Start work

Start work (`/work`) is where you hand a task to an agent or an agent team. You choose who
does the work, describe the task, decide whether it runs now or on a schedule, pick where
it runs, and see what happens afterwards. Open it with the **Start work** button in the
sidebar, or find it in the command palette. You need the `executions:create` permission and
use access to the agent or team.

Who and what are on one screen. **More options** below them holds when it starts, where it
runs and what happens after. Its line says what these are set to, for example "Now, once,
anywhere, no notifications", so you only open it to change something. A choice in there that
stops the work, such as a missing harness, is shown above it without opening it. The action
button stays in view.

What you fill in is kept while the browser tab is open. You can leave the page, for
example to create an agent or a notification, and find the task and your choices again
when you come back. The form is emptied once the work has started. **Guided setup**
opens in a dialog: closing it after you typed something asks "Close guided setup?" first.

## Check namespace access

**Check namespace access** appears when there is a Kubernetes connection. It shows whether
the saved settings of that connection allow reading one Deployment, before you plan an
assessment. Nothing is sent to the cluster and no run starts. People with `audit:read` also
find **Review incident reports of watched Deployments** there; see
[Observe one Deployment](kubernetes-connector.md#observe-one-deployment).

## Read your first GitHub issue

Choose **Read a GitHub issue** on Start work. The button is there once there is a GitHub
connection. Paste a github.com issue URL, select a GitHub connection and confirm the
repository and number. Ask an administrator for a connection scoped to that repository with read-only Issues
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

**Read a GitLab issue** does the same for GitLab, once there is a GitLab connection. Select
that connection first:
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

Under **Who does the work?**, choose **One agent** or **An agent team**. Then pick
a card. Agents that are Active or Draft are offered, and a Draft agent carries a "Draft"
badge: you can run it by hand, but its schedules only fire once it is activated. Each
agent card shows its description, cut to one line, its harness (or "Any harness") and its
autonomy level in a few words, such as "changes need approval"; write in the [description](agents.md) what the agent is for. Archived and Paused
agents are not offered. An agent or team you may only look at is greyed and comes last; the page
says whom to ask. With more than six, a search field appears and the rest is behind
**Show N more**.

## Describe the task

Under **What should be done?**, fill in:

- **Task** (required): the outcome you want, as you would describe it to a colleague.
- **Name** (optional): shown in the executions list instead of the agent name.
- **Repository** (optional, `owner/repo`): shown when the chosen agent or team has a GitHub
  or GitLab connection. It is checked out into the workspace when the connector allows it.
  When you filled it in and then choose an agent without such a connector, the field stays
  and Start work warns that the repository will not be checked out.

For a schedule, only **Task** is shown; it is sent to the agent every time the schedule
fires.

## Run now or on a schedule

Open **More options**. Under **When should it start, and does it repeat?**, choose one of
these. Once you choose a schedule, and when you come from **New schedule**, that part is on
the form itself, under the task:

- **Now**: runs once, as soon as you start it.
- **On a schedule**: repeats. This page schedules agents only, so the option is disabled
  for an agent team ("Team schedules are set in Team Studio"); see
  [Scheduled runs](agent-teams.md#scheduled-runs). The agent must be one you may change. For
  another agent the page says so and leads to a proposal.

Starting work from an event or a connector message is not available yet. Event and webhook
triggers can be saved on an agent, but nothing fires them; see [Agents](agents.md#triggers).

To set a schedule, choose how often it **Repeats** (Minutes, Hourly, Daily, Weekly, Monthly
or Custom) and fill in the matching fields, or choose Custom and enter a **Cron
expression** with five fields (minute, hour, day of month, month, day of week), for
example `0 9 * * 1-5`. The **Time zone** starts as your browser's time zone; UTC is used
when it is empty. The page refuses an invalid cron expression.

The button then reads **Create schedule**. It adds a schedule trigger (cron, time zone and
this task) to the agent by saving a new version of the agent, the same thing Agent Studio
does, and opens the agent page. Nothing runs until the schedule next fires. To change or
remove the schedule later, edit the agent's Triggers in Agent Studio. To see every schedule,
or pause one, open **Executions → Schedules** ([Schedules](executions.md#schedules)).

A schedule fires only while the agent is **Active**, and skips a tick when no run can start
then, for example because the agent is already at its concurrent-run limit. After five
consecutive failures to start a run, ORBIT disables the trigger. A schedule runs on the
agent's own harness or the installation default harness. When there is neither, an Owner
chooses one under **Who does the work?** and that becomes the default. For anyone else Start
work refuses to create the schedule; ask an Owner to set **Settings → General → Installation
default harness** ([Settings](settings.md)). If a schedule does not run, see
[A schedule never fires](troubleshooting.md#a-schedule-never-fires).

## Choose where it runs

For a run you start now, open **More options** and look under **Where should it run?**:

- **Placement**: **Anywhere**, **Local**, **Docker** or **Kubernetes**. This says which
  kind of worker may take the run. "Anywhere" leaves the agent's own placement in charge.
- **Harness**: **Agent default** (the agent's own harness, or the installation default),
  or a specific harness. When the agent has none and there is no default, the only harness
  with a worker online is chosen for you. With more than one, **Harness** is asked under
  **Who does the work?** instead, and an Owner can make the answer the default there. Only
  harnesses that are available and enabled are listed; one you chose before it was turned off
  stays in the list, disabled. A harness stored on an older agent is its default, not a
  lock: the harness you pick here wins for this run.

The page tells you when no matching worker is online, also with **More options** closed.
Inside, it then lists the worker setups for that harness, or offers **Create setup**. When you start
the work and no matching worker is online, Start work reuses an enabled setup for that
harness that covers the agent, or creates one named "Auto: <harness>" (with a number when
that name is taken), enables it and launches it. For work that runs anywhere, it uses the
place where the launcher starts workers, and passes over setups for another place. When ORBIT cannot start workers itself, it creates nothing: the run stays
queued, and its page has the step that gets a worker. See
[Workers](worker-profiles.md#workers-page) and
[A run stays Queued](troubleshooting.md#a-run-stays-queued). For a schedule this section only explains that
runs go to any free worker. For an agent team only the harness choice is sent, not the
placement.

## Notifications and options

**What happens after?**, the last part of **More options**, shows:

- The enabled [notifications](outputs.md) that apply to the chosen agent or team, with the links
  **New notification** and **Manage** (**View all** when you cannot change them). Notifications are set up on the Notifications page, not here.
- Start work does not offer auto-approve or keeping the agent running. Whether writes
  need approval follows the agent's autonomy level ([Approvals](approvals.md)); each piece
  of work runs once and then stops. People who can decide approvals can auto-approve a
  team run from the "Run <team>" dialog on the team page.

## Start

Choose **Start work**. For an agent, ORBIT creates an execution and opens its live
timeline ([Executions](executions.md)). Pressing the button twice, or retrying after a
network error, returns the first run because the page sends an idempotency key. The page
keeps that key with your draft, so when you reload before ORBIT has answered and send the
same form again, the run that already exists opens. Changing who does it, the task, the
name, the repository, the harness or the place starts another run. For an agent team,
ORBIT starts a team run and opens its page.

If the agent or the task is missing, the page shows "Fix before starting" there. A choice
under **More options** that stops the work is named above it, with a button that opens it. If ORBIT refuses the start, "The work was not started" stays at the top of the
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
