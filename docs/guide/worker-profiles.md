# Workers and worker setups

A worker is the program that runs an agent's work. A **worker setup** says what a
worker runs and where: its harness, its image, where it starts and which agents it may take
work from. You create a setup once and launch workers from it. Open **Settings** in
the sidebar; **Workers** is its first tab (`/workers`). Creating, changing and launching setups
needs `settings:write`.

Without a worker online for the right harness, a run waits as Queued.

## Add a worker

1. Open **Workers** and choose **Add a worker**.
2. Pick the **Harness** (for example OpenCode). ORBIT fills in the rest: the image of this
   installation, all agents and the usual CPU and memory. The setup is named after the
   harness, for example "OpenCode worker", with a number when that name is taken.
3. Check **Runs on**. It starts at where the launcher starts workers. When the
   installation does not say, it is where its workers run already (Docker when there are
   none yet).
4. Read **What OpenCode needs to sign in** (the title names your harness). It says which login the harness needs
   and where to put it, before you start a worker that cannot sign in. For Claude Code,
   choose the [variable set](#worker-variables) that holds its key under **Variable set
   with the login**.
   When there is no default harness yet, or only the mock one, a checkbox also makes this
   harness the default, so nobody has to choose it per run. Clear it to keep things as they
   are. If a setup for this harness and place exists already, the dialog offers that one;
   **Set up another** makes a second.
5. Choose **Start worker**. The worker appears under **Live workers** when it reports in.

When ORBIT cannot start workers itself, the page says so at the top ("ORBIT cannot start
workers on this installation") and the button reads **Create and show the command**. See
[Start a worker by hand](#start-a-worker-by-hand).

Which sign-in each harness needs is also in
[From the demo to a real run](first-real-run.md#3-get-a-worker-for-a-real-harness).

### Advanced setup

**Advanced setup** opens the full form, for when the defaults do not fit: your own image,
a pinned version, a harness auth secret, selected agents, permissions, variables or
resources. The editor shows one section at a time.

1. **Runtime**: check the **Name**, pick the **Harness** and the **Target** (where the
   worker runs, for example Docker or Kubernetes). Leave **Image** as it is unless you
   built your own. For a harness that signs in by itself, enter the **Harness auth
   secret**.
2. **Agents**: let the worker take work from all agents, or select the agents.
3. **Permissions**: turn on only what the worker needs, such as web search. The
   switches here are off until you turn them on.
4. **Variables**: attach a [variable set](#worker-variables) when the worker needs a key
   or token in its environment.
5. **Resources**: keep the defaults, or set CPU and memory.
6. Choose **Create setup**. A dialog, "Start <name> by hand", opens for starting the
   worker yourself. Close it when ORBIT starts workers here.
7. On the setup's card, choose **Launch**. A disabled setup cannot be launched: choose
   **Enable setup** in its menu.

### Start a worker by hand

ORBIT starts workers through a launcher, a separate service an installation may leave
out. `GET /api/v1/meta` reports `features.workerLauncher`: true when a launcher is
configured (it does not say the launcher answers right now). `launcherTarget` beside it
says where that launcher starts workers, `docker` or `kubernetes`, and is null when the
installation does not say.

Without a launcher there is no **Launch** button. Each setup's card has **Show command**
instead, and **Add a worker** ends with the command itself: that dialog has issued the
token for you, once. A line under the command says when the worker is online. With a launcher the same dialog is
under **Start by hand** in the setup's menu. When a launch is refused, the reason stays
at the top of the page with **Show command** beside it.

The dialog shows only what fits the setup's target:

| Target | Shown |
|---|---|
| Kubernetes | A Kubernetes manifest |
| Docker, Local | A `docker run` command and a Compose file |

Opened from a setup, the dialog waits for you: **Show the command** issues one new worker token for the setup and shows it once.
Workers that are already running keep theirs. Run the command on the machine that should
do the work.

The command sets the address the worker calls (`ORBIT_API_URL`):

- **Docker and Compose** use the installation's public address (`ORBIT_PUBLIC_BASE_URL`).
  When that address is on the machine itself (`localhost`, `127.0.0.1`), a container
  cannot use it, so the command uses `host.docker.internal` with the same port and maps
  that name to the Docker host. That reaches ORBIT on the same Docker host only; for a
  worker on another machine, put an address that machine can reach. With an `https`
  address the certificate is for the public name, not for `host.docker.internal`, and
  the worker refuses the connection: put an address the certificate names, or the plain
  `http` port of the API on that machine. The notes under the command say so.
- **Kubernetes** uses the address workers use inside the cluster
  (`ORBIT_WORKER_API_URL`).

The address must reach the API service itself. On a chart install the public address
goes through the web app, which does not pass worker requests on, so a worker outside
the cluster needs its own route to the API service.

## Day-to-day

- **Logs** and **Stop** are on each running worker in the setup's card.
- **Relaunch** restarts the workers of a setup after you change it.
- **Launch history** lists launches that have ended, with the error when one failed.
- A setup must be disabled before you can delete it.

If a run stays Queued, see [A run stays Queued](troubleshooting.md#a-run-stays-queued).

## Reference

The rest of this page is reference: the fields of a setup, worker variables, the Workers
page in detail, tokens and the API.

A worker setup (`workerProfile` in the API, which calls it a worker profile) is a
launchable execution-plane worker: image, harness, placement,
agents, sizing and auth. Platform workers are normally launched from a setup by the
in-cluster launcher; the API mints a scoped token per launch and revokes it on stop.

### Fields

| Field | Purpose |
|---|---|
| `harnessKind` | Harness the worker claims (`mock`, `opencode`, `pi`, …) |
| `image` / `imageTag` | Execution-plane image. Empty tag defaults to `ORBIT_IMAGE_TAG`, which the chart sets to the release version (never `latest` in a release install) |
| `target` / `executionDriver` | `local`, `docker`, `kubernetes` (default `docker`); `process` or `docker` (default `process`). Kubernetes worker pods have no Docker socket, so the editor offers only `process` there |
| `agentScope` | `all` (dynamic: new agents included) or `selected` |
| `agentIds` | Allowlist when scope is `selected`. `selected` needs at least one agent: saving or importing it with none is a 422. A setup stored that way by an older release serves no agent and claims nothing until you choose agents or switch to `all` |
| `authSecretName` | Existing Secret with harness auth (OpenCode/Pi). Must be allowed by the installer (`launcher.authSecrets`, default `orbit-opencode-auth*,orbit-pi-auth*`). Binding a new Secret needs `settings:write` and the owner or admin role, so in practice an Owner (the built-in Admin lacks `settings:write`); other setup editors can keep, clear or reuse a Secret already bound to a setup they manage. See [Kubernetes launcher](../development/kubernetes-launcher.md) |
| `env` | Static env. Values are write-only: responses list names as `{ "NAME": { "hasValue": true } }` and never return a value |
| `envMappings` | Connection/secret → env mappings (inline). References only (`envVar` plus `connectionId`, `secretKey` or `secretRef`); other keys are rejected. A connection or secret you may not use is a 422, except in a mapping the setup already has |
| `envMappingIds` | Variable sets shared across setups; see [Worker variables](#worker-variables) |
| `resources` | CPU/memory requests + limits and workspace size |
| `replicas` | Fixed number of worker pods for a long-lived Kubernetes setup (1–20, default 1). Above 1 requires `target: kubernetes` and is ignored for single-execution Jobs; Docker and local setups must use 1 |
| `allowWebSearch` / `allowWebFetch` | Allow the built-in web search and web fetch tools of OpenCode and Claude Code. Both are off by default for headless runs. Switched off, a Claude Code run does not have the tool at all, in subagents either |
| `allowGlab` / `allowGh` | Inject GitLab or GitHub CLI tokens; see [CLI tools](cli-tools.md) |
| `nativeToolPermissions` | OpenCode per-tool `allow`/`ask`/`deny` map; see [below](#native-opencode-tool-permissions) |
| `tools` | Extra command-line tools from the catalog (`GET /api/v1/worker-tools`); see [below](#extra-command-line-tools) |
| `enabled` | Only enabled setups launch |

Provider and model are chosen on the **agent or team**, not on the worker setup. Older
setups may still contain a provider/model pair; it is ignored and migration `0070` clears
those values. The harness auth secret remains a setup field.

### Replicas

A long-lived Kubernetes setup can run a fixed number of pods with `replicas` (1–20;
default 1). The launcher renders that count on the Deployment and every pod takes its
worker id from its own pod name, so replicas never replace one another's heartbeat. All
pods share the launch token: stop or relaunch removes the Deployment and revokes the token
for every replica. One failing pod does not end the launch while another replica is
running; the launch fails only when no replica is healthy. The licence's `workers` limit
counts each replica, not the launch. Single-execution Jobs always run one pod.
Autoscaling (HPA/KEDA) is not built in yet.

### Updating `env`

Send `env` as a map of name to value on create and update:

- a string sets or replaces the value (an empty string stores an empty value);
- `null` keeps the stored value (a `null` for a name with no stored value is a 422 on
  `env.<NAME>`);
- a name you leave out is removed.

The Workers editor cannot add static variables: its Variables section only offers
mappings, and saving keeps the variables a setup already has. Set static values through
the API or an import.

Values are stored unencrypted in the `worker_profiles.env` column (they are not in the
encrypted secret store); the API only keeps them from being read back. Prefer an env
mapping to a secret or connection for real credentials.

### Resources

```json
{
  "requests": { "cpu": "100m", "memory": "256Mi" },
  "limits": { "cpu": "1", "memory": "1Gi" },
  "workspace": { "sizeLimit": "1Gi" }
}
```

Validated as Kubernetes quantities, request ≤ limit; defaults are applied when omitted.
The launcher sets container resources on the Deployment/Job and `--cpus/--memory` for the
Docker driver. Docker refuses a CPU limit below `10m` (0.01 CPU), so a `docker` setup
cannot save, import or launch one, and its bootstrap output is refused. Another target keeps
such a limit in its Kubernetes manifest; its Docker and Compose snippets then set no CPU
limit and say so in a note. **Worker CPU/memory belong here, not in the agent definition.**

### Worker variables

A variable set is a named set of environment variables for worker processes (the API calls
it an env mapping). A value comes from a connection's credential, a stored secret, or a literal value. Literal
values are write-only: responses expose `hasValue`, never the value, and leaving the field
blank while editing keeps the stored value. The worker hands the variables to the harness,
so an agent's shell commands can read a token in a variable set and use it outside
connector capabilities and approvals: add only what an agent may use by itself. Manage them under **Settings → Workers → Worker
variables** (`/environments`; the old `/environment-mappings`
address redirects there).

The list works like the other registries: search by name, variable or connection, a filter
**All / In use / Unused / Needs attention** with counts, which worker setups use each one,
and row checkboxes for **Change access**. **Needs attention** means a variable cannot be
resolved because its connection has no credential. A connection you cannot see is named as
such and does not change the status. A run whose worker uses such a variable set fails
before the harness starts, with the variable name in the error; it never starts without the
variable.

**New variable set** opens its editor, one section at a time: **Details** (name and
optional description), **Variables** and **Access control**. For each variable choose **Add
variable**, enter the **Variable name** (for example `GITLAB_TOKEN`) and a source: either
**Connection** (pick a connection; the name is suggested from it), **Secret** (the key of
a stored secret) or **Value** (a literal value). A variable set needs at least one variable,
and names must be unique. Use a secret for credentials; a literal value is stored in the
variable set and is only hidden from API responses.

Each variable set has a page with its variables and sources, the worker setups that use
it with **Attach to a worker**, **Edit**, and **Duplicate** and **Delete** under ⋯.

Attach a variable set to many worker setups in the worker editor's Variables section, or to
an agent team ([agent teams](agent-teams.md)). Inline mappings on a setup override
attached variable sets for the same env var. Changes to a variable set or to a setup require a
worker relaunch; the Workers UI asks whether to relaunch now or save only (running agents
may be interrupted). API: `GET/POST /api/v1/env-mappings`,
`PATCH/DELETE /api/v1/env-mappings/{id}`. Changing them needs `settings:write`. A variable set
that an agent team or worker setup still attaches cannot be deleted (the API answers `409`
with them in `details`, path `usedBy`); detach it first.

### Workers page

**Settings → Workers** also leads to [Harnesses](harnesses.md) and
[Worker variables](#worker-variables). The page itself has three parts:

- **Setups**: one card per setup, with **Launch** (or **Relaunch**), a menu with
  "Start by hand", Export as YAML, enable or disable, and delete (a setup must be
  disabled first). Without a launcher the card has **Show command** in place of
  **Launch**. The card lists the workers running from the setup, each with **Logs**
  and **Stop**, and says when its last launch failed. **Add a worker** creates a setup
  from a harness and starts it; **Advanced setup** opens the
  worker editor; **Import** loads a setup from YAML. The editor has the sections Runtime
  (which includes the harness auth secret), Agents, Permissions, Variables, Resources
  and Access control, and asks before you leave with unsaved changes. The access you choose
  is saved right after the setup. If that is refused, the editor stays open, says so and
  keeps your choice; saving again changes the same setup.
- **Launch history**: launches that have ended, with a "History" / "Archived" switch.
  Each launch shows its status and, when it failed, the error. **Launch again** starts a
  fresh one and **Logs** shows its container log. An ended (stopped or failed) launch
  has **Archive**, which moves it from History to Archived, and **Delete**, which removes
  the launch record after you confirm. **Archive all ended** archives every launch in
  History at once, and **Restore** on an archived launch moves it back. Running launches
  are on their setup's card, not here.
- **Live workers**: workers that have reported a heartbeat, marked Live, Stale or Offline. A
  worker is stale when its heartbeat stops, and offline when its token no longer works, as
  right after **Stop**. Each row shows the worker build version, the
  connector kinds it advertised and the command-line tools it found. A worker older than the platform is marked
  **Outdated**; one that predates capability reporting is **Legacy**; one without a
  worker token is **Unmanaged**. **Revoke token** stops that worker from claiming new
  work after its next request. When a worker found login material where an agent could
  read it, a notice above the list names the worker and what it found, and the row
  carries "Login material in reach".

Workers advertise their version and broker connectors on every heartbeat and claim. The
API only gives an execution to a worker that supports every connector bound by the
agent's current version, so an old worker without Exchange tools cannot claim an Exchange
run. A setup-bound token still narrows this further to its harness, target and agents.

At startup a worker also looks on its `PATH` for the command-line tools ORBIT knows
(`git`, `curl`, `gh`, `glab`, `rg`, `jq`, `yq`, `nc`, `kubectl`, `helm`, `tofu`, `python3`,
`node`, `cargo`) and reports each one it finds, with its version, on every heartbeat. A
tool counts wherever it came from: the image, a custom image or a mounted volume. Each version check
runs with a three-second timeout and an empty environment apart from `PATH`, so it never
sees the worker's credentials. The worker sends the same list with each claim, and a run
that requires a tool goes only to a worker that reported it (see
[Required tools](#required-tools) and [ADR 0018](../decisions/0018-worker-tool-palette.md)). The OpenCode and Pi images
include `jq`, `nc` (OpenBSD netcat) and `rg` (ripgrep) besides `curl`, `git`, `gh` and
`glab`.

Worker tokens issued through the API expire after 90 days by default. Set
`ORBIT_WORKER_TOKEN_TTL_DAYS` (1–3650) on the API to change that. Tokens created before
this policy get a 90-day expiry when the migration runs. Launcher-issued tokens are also
revoked when their launch stops; revoking a token is immediate for new requests.

Launches that are old enough are archived automatically (see
[Executions](executions.md#statuses-and-retention)). Creating, changing, launching and
stopping setups, and archiving or deleting launches, needs `settings:write`. The API is
`POST /api/v1/worker-launches/{id}/archive` and `DELETE /api/v1/worker-launches/{id}`;
both refuse a launch that has not ended (409). An archived launch goes back to the
history with `POST /api/v1/worker-launches/{id}/unarchive`, or **Restore** under Archived
on the Workers page; **Archive all ended** there archives every ended launch in one go.

On the Workers page a setup's row shows what is running from it: each active launch with
its worker and heartbeat, and any worker started by hand with that setup. A stopped worker
leaves the row at once. **Launch
history** below lists the launches that have ended.

`GET /api/v1/worker-profiles/auth-secrets` returns the installer's allowlist (`patterns`)
and the Secret names already bound to setups you can see (`inUse`). The editor uses it
to suggest a harness auth secret and to say which names are allowed.

### Launch lifecycle

- Long-lived setup → a Kubernetes **Deployment** (recreated after drains/evictions)
- Single execution → a **Job** with TTL cleanup
- Stop deletes the workload; logs are read by the `orbit.launch-id` label
- A worker stopped by the runtime is surfaced as a failed launch with a structured reason:
  `worker_oom` (OOMKilled, with the memory limit), `worker_evicted` (node pressure or drain),
  `worker_exited` (non-zero exit), `worker_lost` (node/pod gone) or `worker_did_not_start`
  (image pull or container config error before the container ever ran; its waiting runs
  keep their retry). A short startup grace (60 seconds) keeps a Kubernetes
  `CreateContainerConfigError` from being terminal while the per-launch env Secret is
  being created. When a launch becomes failed, ORBIT revokes its token and removes its
  workload so a worker cannot keep running after its launch is failed. Exit code 137 alone is
  SIGKILL, not OOM. Every in-flight execution on that worker fails with the same reason,
  pod name, restart count, exit code and termination time; team runs are not retried
  automatically. Only executions that were still in flight are reported: one that finished
  first (for example with its own `succeeded` result) keeps its result. The API polls live
  launches every 15 seconds, so this happens even when nobody has the Workers page open

The setup can also generate copy-paste Docker/Compose/Kubernetes bootstrap output with a
scoped token (`POST /api/v1/worker-profiles/{id}/bootstrap`, which always returns all
three). Generating it (the explicit **Show the command** button in the dialog) issues one
new token for the setup; workers that are already running keep theirs. See
[Start a worker by hand](#start-a-worker-by-hand).

### Tokens

Worker tokens are separate from user API tokens (`orbit_wk_`), scoped and revocable. CLI
deployments set `ORBIT_API_URL` + `ORBIT_WORKER_TOKEN`; workers never receive database,
NATS or master-key credentials.

### Team scoping

A worker setup has an owning access team (`ownerTeamId`, default **Default**). Claim is
restricted to queued executions whose agent is `org`-visible or owned by that team; a
setup can never claim another team's private agent. **Setup visibility is not claim
scope:** making the setup organization-visible does not let it claim agents from other
teams. Execution context/running/events/completion/cancel endpoints re-check the same rule,
so knowing an execution ID is not enough. Agent references on create/update must be visible to the caller.

If a run stays queued while its worker is online, check the agent's `visibility` and
`ownerTeamId` against the setup's owning team. Move the agent, change its visibility, add
it to a `selected` setup, or remove the setup's owning team (if that is safe).

### Extra command-line tools

The OpenCode and Pi images include `git`, `curl`, `gh`, `glab`, `jq`, `rg` and `nc`. A
setup can add more from a small catalog of pinned, checksum-verified tools
(`GET /api/v1/worker-tools`):

| Tool | Class | Version |
|---|---|---|
| `yq` | utility | 4.54.3 |
| `kubectl` | infrastructure | 1.37.3 |
| `helm` | infrastructure | 4.3.3 |
| `tofu` (OpenTofu) | infrastructure | 1.13.11 |

- **What an installation allows.** `ORBIT_WORKER_TOOLS` (Helm `launcher.tools.allowed`)
  lists slugs and classes; the default is `utility`. Set `utility,infrastructure` or `all`
  to offer the rest. The API rejects other tools on save, and the launcher refuses them
  again at launch.
- **Who can add infrastructure tools.** Adding one needs `settings:write` and the owner or
  admin role, so in practice an Owner (the built-in Admin lacks `settings:write`). Other
  editors can keep or remove it.
- **How they arrive.** The launcher copies the selected tools from the
  `orbit-worker-tools` image into a volume mounted read-only at `/opt/orbit/bin`, first
  on `PATH`. On Kubernetes an init container does the copy; on Docker a one-shot
  container fills a shared volume per tool set (label `orbit.worker-tools`, safe to remove
  with `docker volume prune` when no worker uses it). The per-execution Docker driver
  mounts the same volume. Nothing is installed at runtime and the worker stays non-root.
- **Workers you start yourself** do not get them: the bootstrap notes give the copy step,
  or build the tools into your own image.
- **Changing tools** marks running launches for relaunch.

Live workers list the tools each worker found, so you can check that a launch has them.
They also say for which code hosts a worker takes work under a completion policy, and
list what it found where an agent could read it (a token variable, a netrc file, stored
Git credentials, an SSH key, a `gh` or `glab` login), by name or path, never a value.
See [Readiness](agent-teams.md#readiness).

#### Required tools

Agents (`spec.requiredTools`) and skills (`requiredTools`) can name the tools they need,
from the tools workers report: `git`, `curl`, `gh`, `glab`, `rg`, `jq`, `yq`, `nc`,
`kubectl`, `helm`, `tofu`, `python3`, `node` and `cargo`.

- **The run keeps a copy.** When a run is created it stores the agent version's tools and
  those of every skill on the agent version or the run (`requiredTools` on the
  execution). Later edits to the agent or skill do not change a queued run.
- **Only a worker with all of them claims it.** A worker sends the tools it found with
  each claim. One that sends none (an older worker) claims only runs that need none.
- **A run handed straight to a worker is checked too.** A launched single-run worker
  fails the run before the harness starts, naming the tools it lacks.
- **The screens say what is missing.**
  - A queued run whose matching live workers all lack a tool shows "No worker has the
    tools this run needs" and names them.
  - The worker editor's Extra command-line tools group warns when an agent the setup
    is limited to, or a skill on that agent, needs a tool the setup does not add. For a
    setup with its own image it only asks you to check, since ORBIT cannot see what the
    image holds until a worker reports it.

> **Warning:** infrastructure tools act with any credential the worker holds (a
> variable set or a harness auth Secret), outside connector capabilities and
> approvals. Use the [Kubernetes connector](kubernetes-connector.md) for governed cluster
> actions. To require approval for commands that change resources, use **Add approval
> rules** in the editor's warning: it adds an org-wide [tool policy](tool-policies.md)
> rule per tool (`require_approval`, tool `bash`, the tool's suggested `commandRegex`).
> It needs `settings:write`; without it the editor lists the patterns to pass on.

### Native OpenCode tool permissions

OpenCode can enforce per-tool `allow | ask | deny` permissions. Set a JSON map on the
worker setup (`nativeToolPermissions`):

```json
{
  "bash": "deny",
  "shell": "allow",
  "edit": "ask",
  "read": "allow"
}
```

In the web app, **Permissions** shows this map as a table for OpenCode setups: each known
tool is Default (left out of the map), Allow, Ask or Deny, and **Another tool** adds a rule
for any other tool name. A rule can only tighten what the agent's autonomy level allows (the
stricter decision wins), and `webfetch` and `websearch` always follow `allowWebFetch` and
`allowWebSearch`.

ORBIT writes this into `opencode.json` under `permission`. Tool names are OpenCode's
native tool names (`bash`, `edit`, `read`, `webfetch`, `websearch`, …); `shell` only
applies when the harness exposes that name. These permissions are enforced by OpenCode,
not by the ORBIT broker. Connector tools still use ORBIT grants/policy/approvals.
