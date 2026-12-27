# ORBIT UI test plan

A practical, repeatable user flow for validating the web experience. Run it against the
fastest environment available:

- **Local Compose** — `http://localhost:3000` (recommended; see `docs/development/local.md`)
- **Kubernetes** — `http://orbit.example.com` (slower, but validates ingress/proxy/SSE)

Use a fresh database for the full flow (`docker compose ... down -v` locally). Dev auth is
enabled, so the browser needs no login; the web container injects the dev token server-side.

Time: ~25 minutes for flows 1–5, plus ~25 minutes for flows 6–14 and ~25 minutes for
flows 15–19.

---

## Flow 1 — First-run overview (2 min)

| Step | Expected |
|---|---|
| Open `/` | Overview renders; one status strip with six figures (running, queued, waiting for approval, executions 24 h, failed 24 h, agents), each opening a list with the same number; the setup checklist (worker, model, agent, first run) while something is missing; recent executions or empty state |
| Check seeded agents | The “Agents” list shows the demo agents with their status |
| Resize to 390×844 | Bottom tab bar appears (Overview, Executions, Review, Agents, More); **More** lists every page; no horizontal scrolling |
| Press `⌘K` / `Ctrl+K` | Command palette opens; typing an agent or page name and Enter navigates |
| Click an agent | Agent detail opens without a page error |

**Watch for:** console errors, skeleton that never resolves, `401/500` in the network tab.

---

## Flow 2 — Create, activate, and run a mock agent (6 min)

1. **Agents → New agent**
2. Identity: name `UI Smoke Agent`, description “UI test”.
3. Instructions: “You are a concise test agent. Summarize the task.”
4. Model: managed by **The harness**; leave provider/model empty.
5. Add a **Schedule** trigger: it starts as **Weekly**, weekdays at 09:00 in your own time zone, with a
   plain-English summary and the next three runs. Leave it enabled.
6. Autonomy: **Recommend** (level 2); under **Run limits** set timeout 120s, concurrency 1.
7. **Create agent** → redirected to detail page.

Expected:
- Status `Draft`, version 1, trigger listed, and a “This agent is a draft” notice with **Activate**.
- No validation summary. The summary rail in the form shows “Not set” for missing required input.
- The agent is visible in **Agents** under the default “All” filter.

Then:
8. **Activate** → status `Active`.
9. **Run agent** → task “Summarize the current ORBIT deployment.” → choose harness **Mock** (required
   when the agent has no harness and no installation default is set) → **Run agent**.
10. Execution page opens; status moves `queued → dispatched/running → succeeded`.
11. Timeline streams events (dispatch, harness session, logs, output).
12. Output is shown first once the run finishes (Text/JSON switch); Details shows tokens and
    duration; the agent link works; **Run again** queues the same task.
13. Open **Executions** → the run appears; filter by `Succeeded` and `Running`, by part of the task and by period. The filter is in
    the URL (`?status=succeeded`) and survives opening a row and going back.
14. The agent’s **Executions** tab lists only that agent’s runs.

---

## Flow 3 — Failure, cancellation, and live streaming (4 min)

1. On the agent, **Run agent** with a task containing `slow` → queue.
2. Execution page: status `running`; click **Cancel** and confirm in the dialog (focus starts on
   **Keep running**).
3. Expected: `cancelled`, timeline shows the cancellation, no orphaned running state.
4. Run with a task containing `fail` → expected `failed` with an error block and error event.
5. While a run is active, refresh the execution page:
   - SSE reconnects, replays events from `seq 1`, then tails.
   - No duplicated events.

---

## Flow 4 — Versioning and editing (3 min)

1. **Edit** the agent → change instructions and autonomy to **L3 Prepare**.
2. **Save changes** → detail shows version 2.
3. **Versions** tab: v2 current, v1 preserved with checksum/timestamps.
4. Edit again and save without changes → saved, no new version. Set autonomy back to the
   version 1 level and save → version 3, with the same checksum as version 1.
5. **Configuration** tab: YAML matches the current version; **YAML** export downloads.

---

## Flow 5 — Credentials, providers, and audit (4 min)

### Models
1. **Model providers**: same layout as Agents (search, type filter with counts, status
   column, row checkboxes with **Change access**, count).
2. **New provider** opens Provider Studio: type OpenAI-compatible, Connection name `Broken
   Gateway`, base URL `https://example.invalid/v1`, credential `sk-test`. **Test
   connection** shows "Test failed" with the reason. Saving without a default model jumps
   to Models; set `test` and save.
3. The provider page shows **Credential: Stored, encrypted**, never the value. **Test** →
   status **Test failed** and a callout; the list shows the same until reload.
4. Edit → change the default model and save (a tested provider keeps its catalog). Change
   the base URL without a credential: Connection asks for it again. Replace the credential;
   it never appears in the response or UI.
5. ⋯ **Disable** → status Disabled and a callout with **Enable**. At 360 px rows show the
   type on the meta line and Save is pinned above the tab bar.

### Connections
6. **Connections** list: same layout as Agents (search, **All / Connected / Check failed / Not
   checked** filter, status column, row checkboxes with **Change access**, count). **Connect**
   on a catalogue card opens Connection Studio at `/connections/new?connector=<slug>` on the
   Account section.
7. **New connection**: service **X**, credential `invalid-test-token`, capability
   `posts.search` (Capabilities groups them as Read only / Change data / Publish or send,
   each with **Allow all**), Advanced config `{"query":"#orbit"}`. Create with no name or an
   invalid URL jumps to Account and lists the problem.
8. The connection page shows what agents may do, by group and **Credential: Stored,
   encrypted**; no secret in the network payload. Edit keeps the stored credential when the
   field is left empty. **Test**, then remove the connection from the ⋯ menu.

### Account, settings and logs
9. **Your account** (`/account`): identity, org, permissions. **Settings → License and
   installation**: platform/feature readiness.
10. **Your account → API tokens → New token** → token shown once; copy works; list shows
    prefix only; revoke it.
11. **Audit log** (`/logs`): recent audit activity contains agent/execution/provider/token actions.

---

## Flow 6 — Real OpenCode harness (5 min, optional)

Requires a host OpenCode worker (`make worker-opencode`) or the Kubernetes OpenCode
worker with imported auth.

1. Create an agent: harness **OpenCode**, model management **Harness**,
   provider `opencode-go`, model `deepseek-v4-pro`, timeout 240s.
2. Add a harness config override if the UI exposes it:
   `{"autoApprove": true, "standalone": true, "model": "opencode-go/deepseek-v4-pro"}`.
3. Activate, run: “Reply with exactly: UI_OPENCODE_OK”.
4. Expected: `succeeded`, output text contains `UI_OPENCODE_OK`, session ref present,
   token usage > 0, timeline shows text/tool/usage events.
5. Run a long task and cancel → `cancelled`.

---

## Flow 7 — GitHub read via the tool broker (3 min, working locally)

Prerequisite: a host OpenCode worker (`make worker-opencode`) or the Kubernetes OpenCode
worker, plus a GitHub connection for a public repo (no credential needed for reads).

1. Create a GitHub connection with `{"allowedRepositories":["cli/cli"],"defaultRepository":"cli/cli"}`.
2. Create an agent: harness OpenCode, GitHub connector, capability `issues.list`,
   autonomy L1.
3. Run: “Use tools.orbit.github_issues_list({owner:'cli',repo:'cli',state:'open'})
   and return 3 titles.”
4. Expected: `succeeded`; timeline shows the broker ready, the `issues.list` tool call,
   and completion. Reasoning/step/usage noise is hidden by default; choose
   **Everything** to reveal it.
5. `pwd` in a harness shell must print `/tmp/orbit-workspaces/<execution-id>`, never the
   ORBIT repository directory.

## Flow 8 — Connector read path (X) (3 min)

1. Create an X connection with a **real** bearer token (or keep the invalid one for a
   negative test) and config `{"query":"#orbit"}`.
2. Create/bind an agent: X connector, connection selected, capability `posts.search`,
   autonomy L1/L2.
3. Run with task “Summarize recent posts” and optional payload `{"query":"#orbit"}`.
4. Expected with a valid token: execution succeeds and the timeline shows
   “Fetched N X post(s)”; output summarizes untrusted posts.
5. Expected with an invalid token: execution `failed` with a clear 401 message
   (“check bearer token/API plan”), not a silent empty result.

---

## Flow 9 — Approvals / GitHub writes

These are the acceptance steps for approvals of GitHub writes.

1. Create a GitHub connection (fine-grained PAT or read-only public access) with
   `allowedRepositories` set to a test repo.
2. Agent: harness OpenCode, GitHub connector, `issues.list` + `issues.comment`,
   autonomy **L3**.
3. Run “List open issues and propose a comment on #1”.
4. Expected: read tool succeeds; the write tool creates an approval and pauses.
5. Open **Approvals** (pending): approve with a comment.
6. Expected: comment appears on GitHub; execution continues; `tool.call.approved` audit.
7. Repeat and reject → write does not execute; agent receives a denied tool result.
8. Switch autonomy to L2 → writes are denied immediately (no approval prompt).
9. Switch to L4 with the write allowlisted → write executes without approval.

---

## Flow 10 — Start work (4 min)

| Step | Expected |
|---|---|
| Open `/work` (sidebar **Start work**) | One form: **Who does the work?** and **What should be done?**, then **More options**, folded. Its line says what is set, for example “Now, once, anywhere, no notifications”. The start button stays in view (above the menu bar on phones) |
| Who → **One agent** or **An agent team** | Active and draft agents (drafts marked); teams are listed. With more than six, a search field and **Show N more** |
| Who → **Set everything myself** / **New team** | Opens the normal Studio. Saving returns to `/work`, restores what you typed and selects the new resource. Cancel also returns without losing the draft. No run starts automatically |
| Who → **Guided setup** | Opens in a dialog; closing it after you typed something asks first |
| Resource lists | Agents, teams, connections, providers, skills, variable sets, worker setups and notifications all show the owning or target team and visibility; team and visibility filters and **Select all** are present where bulk actions apply |
| What | Task and an optional name. **Repository** only when the agent or team has a GitHub or GitLab connection. A schedule only carries its task |
| More options → When → **Now** | Default; **Start work** queues one execution |
| More options → When → **On a schedule** | The part moves into the form itself. Schedule picker: Minutes, Hourly, Daily, Weekly, Monthly or Custom, with only the controls that frequency needs, a time zone (yours by default), a plain-English summary, the next three runs and the cron it stores. The button reads **Create schedule**; saving adds a schedule trigger with this task and time zone to the agent (new version) and opens the agent, where it reads e.g. “Every weekday at 09:00 Amsterdam time”. Disabled for an agent team |
| When → Custom | Invalid cron shows why (for example “Invalid value for minute: 61”); **Edit as cron** from any other frequency opens it with the current expression |
| More options → Where | Placement (Anywhere, Local, Docker, Kubernetes) and harness cards, including **Agent default**; any available harness can be chosen. For a schedule, a notice that runs go to any free worker instead |
| Where → pick a harness without an online worker | The worker setups for it are shown, or **Create setup**. The warning is also shown with **More options** closed |
| More options → What happens after? | The notifications for the chosen agent or team, with **New notification** and **Manage** |
| Start with something missing | Goes to the first part with a problem and lists what to fix there. A problem under **More options** is named above it, with a button that opens it |
| Start work | Execution starts; without an online worker a matching worker setup is reused or created and launched, if ORBIT can start workers; redirect to the execution |

**Watch for:** a schedule whose next runs disagree with the agent page after saving, and controls wrapping off-screen at 360px.

## Flow 11 — Agent Teams and queue (5 min)

| Step | Expected |
|---|---|
| Open `/agent-teams` → New | Primary + subagents; native mode disabled for non-OpenCode primaries |
| Save a team | Card shows mode, agents (primary/subagent), skills, optional work source |
| Run | Primary executes, then each subagent in order; steps visible in the run dialog |
| Queue | Enqueue `owner/repo#123`, run pending, retry/requeue/cancel per item |
| Team Studio → Agents → **Steps you draw** | The agents chosen so far become a line of steps on the canvas. **Examples** inserts a workflow; dragging from an output dot to another step adds a line in that output's colour and with its condition; letting go over empty canvas adds a connected step; the selected step offers its other outputs (done, failed, always) under its card without moving anything; selecting a step or line opens its fields below the canvas (beside it on very wide screens and in **Full screen**), with **Inputs** and **Outputs** sections; dragging a step enables **Tidy up**, which arranges the steps again; Cmd/Ctrl-click selects several steps and dragging one moves and saves them all; on a touch screen, dragging from an output to empty canvas adds a step too; **Undo** and **Redo** step through changes; **List** shows the same steps as a form and is the default on a phone |
| Workflow problems | Saving with a step that no line leads to, a step without an agent, or an outcome line without that outcome names the problem in the Agents section |
| Run a workflow team | The run page draws the graph: finished steps are coloured, the working step spins, steps and lines not reached are dashed; a step that ran twice shows `2×`; the step list shows **Run 2** and the reported outcome. A run that fails on a loop limit marks the step as **limit reached**. The Run dialog starts with a blank task; blank runs the team's goal. A workflow too large for the card pans, shows a small map and opens whole with the **Open larger** button; at 360px the picture is an overview and **Steps as text** is open |
| `/agent-teams` list | Same layout as Agents: search, **All / Picks up issues / On demand** filter, status column, row checkboxes with **Change access**, count under the list |
| **Runs** (header) | `/agent-teams/runs`: search plus a **Not archived / Archived / All** filter; old `/agent-teams#runs` links land here |
| Stop a running team run | Start a run whose first step is slow (mock harness, task containing `slow`); its page shows **Stop run**. Confirming ends the run as cancelled and its steps show cancelled without a reload; a finished run, or a user without `executions:cancel`, has no button; the button fits at 360px |

### Workflow canvas keyboard and touch

- Tab to a step on the canvas, press Enter: the editor panel shows that step and a screen
  reader announces "Step … selected". Escape clears it.
- With a step selected, arrow keys move it 5px (Shift: 20px); after the key is released the
  new position stays when you select another step, and Tidy up is enabled.
- Connection dots react within 10px of the dot (touch or mouse), except where a line starts.
- Examples over an existing workflow open the in-app "Replace the current workflow?" dialog.
- With the OS "reduce motion" setting on, selecting a step and "show everything" do not animate.

## Flow 12 — Skills (5 min)

| Step | Expected |
|---|---|
| `/skills` | Rows like Agents: whole row opens the skill, columns Skill / Used by / Updated, **All / In use / Not used** filter, header checkbox selects all shown |
| **New skill** | Skill Studio at `/skills/new`: rail with Identity, Instructions, Bundled files, Access control; Create stays in view (pinned on phones) |
| Create with nothing filled | Jumps to Identity and lists “Enter a name.” and “Enter a slug.” |
| Name `Release Notes Writer!` | Slug fills in as `release-notes-writer` until edited by hand |
| Instructions → Preview | The body renders as Markdown |
| Bundled files → New file `scripts/check.txt` | Path error: scripts must end in an allowed extension |
| Upload a PNG and a `.py` | The PNG is refused (“not a text file”), the `.py` is added |
| Create | Opens `/skills/<id>`; its SKILL.md frontmatter has `name: <slug>` and the description from the form |
| Skill page | Formatted / SKILL.md views, bundled files expand to their contents, **Used by** lists agents and teams with links |
| A skill whose SKILL.md name or description differs (e.g. imported or older) | Warning on the skill page; Edit shows what Save will change; one Save fixes it and keeps other frontmatter keys |
| Delete a skill an agent uses | Refused before any question: a message names the agent and says to remove the skill there first |
| Run an agent with the skill | Script is materialized and executable in the workspace |

## Flow 13 — Workers, launches, and env mappings (4 min)

| Step | Expected |
|---|---|
| `/workers` → **Advanced setup** | **New worker setup**: harness, target, driver and image version (**Follow the platform** by default, or **Pin a tag**). No provider or model: those belong to the agent |
| Agents / Shared skills | **Select all** and **Clear** work |
| Env variable mappings | Add row, choose connection, set the env var name; saved and reloaded |
| `/environments` (and `/environment-mappings` redirects) | Same layout as Agents: search, **All / In use / Unused / Needs attention** filter with counts, columns Variable set · Status · Used by · Updated, row checkboxes with **Change access** |
| **New variable set** | A form with Details / Variables / Access control; saving with no name, no variable, a bad or duplicate name, or a variable without a source opens the section and lists why |
| Variable set page | Variables with their source, **Used by** with **Attach to a worker** (opens the profile with it ticked), **Edit**, ⋯ **Duplicate** (opens a prefilled copy) and **Delete** (refused while a worker setup uses it, and the message names the setup) |
| A variable whose connection has no credential | Status **Needs attention** and a callout naming the variable |
| A variable whose connection the viewer cannot see | The source reads “A connection you cannot see or that was deleted”; the set keeps its status, and the editor says that it cannot be saved with that connection |
| Enable + Launch | Launch appears in Launches; Pod/Job created when a launcher is configured |
| Without a launcher | Clear error: no worker launcher configured |
| Launches filter | Active / History / Archived |
| An ended launch in History | **Archive** moves it to Archived (badge "Archived"); **Delete** asks first, then removes it; a running launch offers neither; without `settings:write` neither is shown |
| Live workers | Workers that report a heartbeat are listed first, with Live or Stale state |

## Flow 14 — OIDC, theme, and execution detail (4 min)

| Step | Expected |
|---|---|
| Settings → Sign-in (`/settings/sign-in`) | Says whether OIDC sign-in is active; save issuer/client/scopes; reload shows stored values; a restart of the API (in OIDC mode) applies them |
| Theme (account menu at the bottom of the sidebar, or `⌘K` → “theme”) | Light / Dark / System; switches instantly; persists across reloads; no flash on load |
| Settings tabs | Workers, Access, General, Sign-in, License and installation, Audit log; each is a page with its own address, and a role sees only the ones it can open. The menu entry opens Workers for an Owner and General for Admin, Operator and Viewer |
| Old Settings links | `/settings#account` and `/settings#tokens` open `/account`; `/settings#members` opens `/access`; `#sign-in` and `#installation` open their pages, `#policies` opens General, `#auto-mode`/`#self-learning` open their pages, and `#audit` opens `/logs` |
| User menu → **Your account** | `/account` shows account details, your API tokens (create, copy once, revoke) and **Sign out** |
| Execution detail | Timeline with **Story / Everything** and **Follow**; type chips, tool/action text and effect filters with URL state (`?events=tools&tool=github_issues_list`), hidden count and clear, expandable `tool × N` groups (errors/approvals expanded); filters keep applying to live events and do not reorder them; Details rail with trigger, harness, duration, tokens and IDs; Input and Output each switch between Text and JSON and can be copied |

## Flow 15 — Notifications (3 min)

| Step | Expected |
|---|---|
| `/outputs` | Same layout as Agents: search, **All / On / Failing / Off / Cannot send** filter with counts, columns Notification · Status · Sends · Updated, count under the list; the whole row opens the notification |
| **New notification** | A form with Destination / Trigger / Message; Create with no name or URL jumps to Destination and lists both |
| Trigger | **Every agent / One agent / One agent team**; choosing one shows its picker; no events chosen blocks saving |
| Message | The example updates with the note; for **Webhook** it shows the JSON body |
| Notification page | Status On, **Send test**, **Edit**, ⋯ **Turn off** (status Off and a callout with **Turn on**), **Delete notification** returns to the list |
| Edit | The URL field says a URL is stored; saving with it empty keeps it |
| Create with **On** unticked | The notification starts Off |
| After a run that matches | **Recent deliveries** lists it (Delivered, Refused, Retrying with the next try, or Gave up) with its run, HTTP status and error; a refused or abandoned last delivery shows **Failing** in the list and a callout on the page |
| A member opens an organisation-wide notification | Deliveries show their status but not which run they were about |
| 360 px | Rows collapse to name, status and one meta line; Save is pinned above the tab bar |
| A URL that points at `http://169.254.169.254/` | Refused; Destination shows the server's reason (cloud-metadata addresses are always blocked) |
| An organisation-wide notification as a non-admin | Refused: only an owner or admin may manage it |

## Flow 16 — Access: people, teams, roles and policy (8 min)

Needs a licence with `teams`, `resource_permissions` and `custom_roles` (see
[licensing.md](licensing.md), “Local test license”). Without one the checks below show the
licence messages instead.

| Step | Expected |
|---|---|
| Sidebar → Settings → Access | Access has tabs People, Access teams, Roles, Policy |
| `/access` (People) | Everyone in the organization with org role, access teams and team role, status and seat usage; search filters by name or email |
| People as an Admin or Operator | Read-only: no Add person, no role menus, no Deactivate |
| **Add person** (owner) | Email, optional display name, org role, optional access teams; the person appears as Active and counts a seat; a known email is refused |
| Change a role to or from Owner/Admin | A confirmation first; other role changes apply at once with **Undo** in the toast |
| **Deactivate** a person | Status Deactivated; their API token gets `403` "user is disabled"; you cannot deactivate yourself or the last active owner; **Reactivate** restores them |
| `/access/people/{id}` | Org role and what it means; access teams with team role (change, remove, add); resources owned by or shared with their teams |
| `/teams` and `/teams/{id}` | Redirect to `/access/teams` and `/access/teams/{id}` |
| `/access/teams` without a licence | A notice “More teams need a license”; the Default team exists |
| `/access/teams` with a licence → New team | Name and slug; the team appears in the list |
| Add a member | Choose a user and a team role: Manager (manages), Contributor (uses) or Read-only (sees); change it in place later; members synced from an IdP group are marked |
| Team → **Add resources** | Chosen resources get this access team as owner |
| **Agents** list → tick rows → **Change access** | Dialog “Change access for N selected”: owning team and visibility (private, team, organisation), both on “Leave unchanged”; **Update access** waits for a choice, and only what you choose changes |
| Open the same agent as a member of another team | The agent is not listed and its URL shows “not found”, not “no access” |
| `/access/roles` → new custom role | Built-in roles are explained; permissions are picked from grouped lists; you cannot add one you do not hold |
| `/access/policy` | Strict team isolation asks for confirmation with its impact; sign-in group mappings (group → org role, group → access team) save and say a restart applies them |
| Change a user's role | The audit log shows `user.role_changed`; you cannot change your own role |
| Audit log (`/logs`) → **Access teams** filter | Shows `access_team.*` entries; people changes show as `user.created`, `user.deactivated`, `user.reactivated` |

## Flow 17 — Harnesses and the in-app handbook (3 min)

| Step | Expected |
|---|---|
| `/harnesses` | Harnesses grouped as Available (mock, OpenCode, Pi, Claude Code) and Planned (generic); no harness is scaffolded at the moment; health on each card comes from live worker heartbeats; a “Workers” section counts the live workers and the harnesses they offer, with **Open Workers** |
| `/documentation` | The handbook opens without network access, with the sidebar from `docs/navigation.yaml` |
| Open a page and use a link between pages | Navigates inside the handbook; no page is missing from the sidebar |

## Flow 18 — Export and import (4 min)

| Step | Expected |
|---|---|
| Agent page → **Export as YAML** | A YAML file downloads; it holds the agent spec and no secret values |
| Skill page → **Export SKILL.md** and **Export with files (YAML)** | Both download |
| Agents list → **Import** | Dialog “Import from file” with a mode (Create only, Create or update, Update only); choosing a file runs a dry run that lists each item before anything is written |
| Import the exported agent again with **Create only** | The dry run reports a conflict for the existing name; with **Create or update** it reports an update |
| Settings → General → **Tool policies** (`/settings/tool-policies`) | Every rule is listed in plain words. **New rule** adds one for all agents, the switch on its row takes it out of effect, and **Delete** removes it. A rule for one agent, a priority and an impact text need the API or an import (kind Tool policy) |

## Flow 19 — Bulk archive and delete (3 min)

| Step | Expected |
|---|---|
| Agents list → tick two agents | A selection bar with **Change access**, archive and delete |
| **Archive** | A preview explains mixed selections (already archived, in use) before you confirm; archived agents leave the list |
| **Archived** filter → **Restore agent** on the agent page | The agent returns as before |
| **Delete permanently** | Names the agents and says execution history is kept; a partial failure leaves the failed ids selected |
| Skills list → select a skill an agent uses → delete | The confirmation names the agents and teams that use it |
| Archived agent in an agent team → **Delete permanently** on its page | A message names the team; nothing is deleted. Remove it from the team, retry: the confirmation lists executions, triggers and outputs that go with it |
| Provider or connection an agent uses → **Delete** / **Remove connection** | The refusal names the agent (and team, environment mapping or worker profile); the item stays |
| Change the filter or search with rows ticked | Only ticked rows that are still on screen are counted and acted on |

---

## First issue read

Repeat the Read-only issue guide workflow with Docker, a production web build,
debug API and worker binaries and Chromium installed by Playwright 1.58.2.
Run `node scripts/test-issue-guide.cjs` with `NODE_PATH` pointing at the
Playwright installation's node_modules. Use free loopback ports 13266 and 18266.

On 12 December 2026 the automated fresh development owner took 6.4 seconds
from opening Start work to a result at 1280px. The 360px pass reused the
reader in 5.6 seconds. The fixture supplied a scoped connection, restored a
missing worker and checked a reload. No provider, manual intervention or live
GitHub account was used. These are scripted timings, not human usability data.

## Negative and security checks

- No secret value appears in HTML, JSON responses, execution events, logs, or tool output.
- Read-only access cannot mutate: start the API with `ORBIT_DEV_USER_ROLE=viewer` and check
  that create, edit, run and delete controls are absent or refused with a clear message
  (dev mode is owner by default).
- Validation errors return field paths; the form highlights the section.
- Invalid cron, empty instructions, unknown harness/provider are rejected.
- Idempotency: double-click **Run agent** in the run dialog with the same key creates one execution.
- Destructive actions (archive, delete, revoke, cancel) ask in an in-app dialog that names the
  object; none use the browser’s native confirm.
- Deleting/archiving an agent preserves execution history by default.
- Unsaved changes (#439): on `/skills/new` and `/agent-teams/new`, type a name, then press
  browser Back, press Forward after going back to the form, and pick a page in the command
  palette (Ctrl/Cmd+K). Each opens "Leave without saving?"; **Keep editing** stays on the form
  with the draft and the URL intact, **Leave page** goes to the chosen page. A clean form
  navigates without a prompt, and saving never prompts.

## What to record

For each failure: page, action, expected vs actual, request id (response header
`x-request-id`), screenshot, and whether it reproduces after `down -v`.

## Browser approval regression

From the repository root with Docker running, leave loopback ports 13266, 13295 to 13307,
18266 and 18295 to 18307 free: the script runs every review journey. Run the following on a
machine with Chromium system dependencies.

```sh
pnpm install --frozen-lockfile
pnpm --filter @orbit/web build
cargo build --locked --bin orbit-api --bin orbit-worker
./scripts/review/test.sh
```

The Review journey CI job runs Chromium at 1280 and 360 pixels with a new
PostgreSQL container. The real worker starts a CLI fixture using the Claude Code
adapter. It calls the execution broker directly. A loopback server counts PR
requests. Only approval may send one request. Rejection, advancing the stored
deadline and cancellation must send none. Reload and a stale decision exercise
both the UI and API. The fixture discards service logs and uses dummy secrets.
This checks the broker path, leaving real CLI and live GitHub verification separate.

At both widths it then reviews a change in the web app alone (#659). The fixture
commits an edit, a removal, a move and a lockfile and asks to push them to a
disposable Git remote. The journey reads both sides of the edit, opens the
folded lockfile from the keyboard, checks that the page does not scroll
sideways, and confirms, adds a note and approves with the keyboard only. The
remote branch must then be at the proposed commit. Three more cases follow: a
binary file withholds the web confirmation and is rejected; a HEAD that moves
after the request leaves the approval unused and the remote untouched; and a
second reviewer who approves after a rejection is told who rejected it.
