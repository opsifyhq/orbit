# Tool policies

Tool policies add per-call `allow | require_approval | deny` decisions on top of autonomy
and capability grants. They can only make a decision stricter; a license or policy can
never grant a capability.

## Rules

`GET/POST /api/v1/tool-policies`, `PATCH/DELETE /api/v1/tool-policies/{id}`. Listing needs
`settings:read`; creating, changing and deleting need `settings:write`.

In the web app, open **Settings → General → Tool policies** (`/settings/tool-policies`). The
page lists every rule in plain words. **New rule** adds one for all agents, the switch on a
row takes a rule out of effect without deleting it, and **Delete** removes it. To change a
rule, delete it and add it again. A rule for one agent, a priority and an impact text are
set through the API or an [import](portable-export-import.md).

Rules are scoped to the org and optionally an agent
(`agentId`); agent rules extend org rules. A rule has a `name`, `priority`, `enabled`,
`action`, `matcher`, and an optional `reason` and `impact` (shown in the approval).

| Matcher | Example |
|---|---|
| `tool` glob | `Bash`, `Read`, `github_*` |
| `capability` glob | `issues.*` |
| `effect` | `read`, `write`, `external_side_effect` |
| `connection` glob | `github-prod` |
| `pathGlob` | `secrets/**`, `src/**` |
| `commandRegex` | `^rm -rf`, `^git push` |

All configured fields must match. Empty matchers match everything (use for a default
`require_approval`). Unknown matcher keys are refused when a policy is saved or imported,
so a misspelled key cannot leave a rule that matches every call, and so is a blank
`commandRegex`.

The `capability` and `connection` matchers only apply to connector tools. Native harness
tools (`bash`, `edit` and so on) carry no capability or connection, so a rule that sets
either never matches them, even a `deny` rule. Use `tool`, `effect`, `pathGlob` or
`commandRegex` for native tools. An aliased connector binding names its tools with the
alias (`kubernetes_prod_pods_list`); match that name or a glob such as
`kubernetes_prod_*` in `tool`.

### Matching rules and fail-closed behaviour

| Case | `deny` / `require_approval` rule | `allow` rule |
|---|---|---|
| `pathGlob` set, several paths in the arguments (the working directory included) | matches when **any** path matches | matches only when **every** path matches |
| `pathGlob` set, no path can be extracted from the arguments | **matches** | does not match |
| `commandRegex` set, no command can be extracted | **matches** | does not match |
| `commandRegex` set but not a valid regex | **matches** | does not match |
| Relative path escaping upwards (`../../etc/x`) with a known cwd | resolved against the cwd, then globbed | same |
| Same, but no cwd is known, against an absolute glob (`/etc/**`) | **matches** (location unknown) | does not match |
| `~`-rooted path against an absolute glob | **matches** | does not match |
| Tool name | case-insensitive (`bash` = `Bash`) | case-insensitive |

Consequences: a `deny` rule that sets `pathGlob` or `commandRegex` also denies calls that
carry no inspectable path/command, so scope such rules with `tool` (for example
`tool: "Bash"`) to avoid blocking unrelated tools.

Extracted path keys: `path`, `file_path`, `filePath`, `paths`, `files`, `file`,
`filename`, `fileName`, `target`, `destination`, `directory`, `dir`, `cwd`, `workdir`,
`workingDirectory`, `old_path`, `oldPath`, `new_path`, `newPath`, `src`, `dst`, `source`,
`dest`. `pattern` is a path only for `glob`/`find`/`ls`/`list`; for `grep` it is a content
regex and is ignored. For `deny`/`require_approval` rules, path-like strings (containing
`/`, or starting with `~` or `..`) under any other key are inspected as well, and so is
every word of a command: `/etc/**` matches `cat /etc/shadow`. An `allow`
rule needs a path under one of the keys above, and every string under these keys or a
key whose last word is `path`, `file`, `dir`, `directory`, `folder`, `cwd` or `root`
(such as `notebook_path` or `targetDir`), at any depth, must match too. Text such as
`content`, `old_string` or `command`, and paths under other keys, are not read for it. Command keys:
`command`, `cmd`, `script`, `commandLine`, `command_line`, `cmdline`, `argv`.

**Limits.** `commandRegex` is a best-effort filter over the command text, not a sandbox:
shell quoting, variables, `eval`, scripts and command substitution can express the same
operation in ways a regex does not match. The same holds for `pathGlob` in a command: a
path that the shell puts together (from a variable, a wildcard or after `cd`) is not seen,
and a word that only looks like a path (in a message, or a file written with `cat <<EOF`)
counts as one. Paths are normalized lexically (symlinks are not
resolved). Use harness sandboxing and the autonomy level for hard guarantees.

## Precedence

Platform deny → rule deny → require_approval → allow. An `allow` rule cannot bypass a
platform approval or denial. With no matching rule, the platform autonomy/approval
decision is the default. Native harness tools therefore run unattended at L4/Auto,
require approval at L3/Auto and are denied for writes at L1/L2. Add an explicit
`require_approval` rule to make a native tool ask again at L4.

## Auto mode (Layer 5 decision model)

Auto mode is optional and configured under **Settings → General → Auto mode**
(`/settings/auto-mode`, `GET/PUT /api/v1/settings/auto-mode`): reading the settings needs
`settings:read` and changing them `settings:write`. Turning auto mode on, or changing its
protocol, provider or model while it is on, lets a model approve tool calls in place of a
person, so it needs full authority: an Owner, or a custom role with every permission. It runs a decision model in the control
plane for tool calls that reached the **default-ask band**: the deterministic platform and
tool-policy evaluation returned `require_approval` with no matching rule. Calls denied by
autonomy, capability grants or an explicit rule, and calls with an explicit
`require_approval` rule, never reach the model. The model can answer `allow`, `deny` or
`ask`; it cannot weaken a platform deny or explicit rule.

Two protocols are supported against an OpenAI-compatible provider record: OpenAI-compatible
chat completions and System One's native `/systemone` state/questions API. Provider
credentials stay in the control plane; the worker only calls
`POST /api/v1/worker/executions/{id}/decision`. A timeout, transport failure or invalid
model answer uses the configured fail-closed fallback (`ask` by default, or `deny`). Per-run
call/token budgets also fall back when exhausted. Each decision is appended as an execution
event and audit entry, with the model request id when the provider returns one. The
Settings card also shows recent classifier decisions and has a **Test connection** button
(`POST /api/v1/settings/auto-mode/test`) that sends a harmless synthetic tool call without
creating an execution. Recent decisions are available at
`GET /api/v1/settings/auto-mode/status`: callers with `audit:read` see all of them, others
only the decisions on executions whose agent they can view. Per-run details appear in the
execution timeline and audit log.

## Enforcement

The worker broker evaluates rules for connector tools and exposes `POST /policy` for
native hooks. Approvals (see [Approvals](approvals.md)) are durable, scoped to the
execution, expire with it, and record the rule, reason, impact and arguments. Every deny/approval is audited and appears as a
`tool_call` execution event. See `docs/architecture/runtime-contract.md` and the launcher docs.

### Native tools (`POST /policy`)

The broker does not trust the caller's metadata. The effect is derived from the tool name
(case-insensitive); `effect`, `capability` and `connection` in the request are ignored
(a disagreement is logged as a warning). Every tool call of an OpenCode, Pi or Claude Code
run goes through this check, also for agents without connectors or rules. ORBIT's own
connector tools (`orbit_<tool>` in OpenCode, `mcp__orbit__<tool>` in Pi and Claude Code) are
allowed here and
checked by the broker when they run, but only when the harness hook reports that they come
from the ORBIT MCP server. A workspace tool with the same name is checked as a native tool
(see [runtime contract](../architecture/runtime-contract.md)).

| Effect | Tools |
|---|---|
| `read` | `read`, `grep`, `glob`, `list`, `ls`, `find`, the dispatchers `task`, `subagent`, `agent` and `codemode`, and the harness-internal `todowrite`, `todoread`, `question`, `skill`, `toolsearch`, `listagents`, `taskstop` |
| `external_side_effect` | `bash`, `shell`, `webfetch`, `websearch`, `monitor` |
| `write` | `edit`, `write`, `patch`, `multiedit`, `apply_patch`, `notebookedit` and **any unknown tool** |

The platform decision comes from `evaluate_capability` with the agent's autonomy level and
approval mode, so `allow` rules cannot bypass approval at the lower autonomy levels or with
`approval_mode=always|writes`. Relative paths resolve against the execution workspace.

`task`/`subagent` and Claude Code's `agent` are the harness's internal dispatch tools, not
external actions. They are
classified as `read` so native Agent Teams can start subagents at Observe/Recommend. The
subagent's own `bash`/`edit`/`write` calls are evaluated separately by the same hook and
remain subject to autonomy, approval mode and tool policies. Pi's `codemode` is treated
the same way: its script calls tools through Pi's tool pipeline, and each of those calls is
checked on its own. OpenCode's `execute` tool also runs a script; the tools it calls are
checked on their own, and a `fetch` it makes is checked as a `webfetch` call with the
URL and method as arguments (only `GET` and `HEAD` are possible from a script). Claude Code keeps MCP tools, ORBIT's own included, behind its
`ToolSearch` tool, which only loads tool definitions, so that is a `read` too. Names are
matched without regard to case; every other Claude Code tool (`Workflow`, `CronCreate`,
`SendMessage` and so on) is unknown and therefore a `write`.

**Unknown tools in a Claude Code run.** At level 4 with approval mode `auto` a write
normally runs without an approval. In a Claude Code run that holds only for the tools in
the table: a tool ORBIT does not know by name still needs an approval, with the reason
"ORBIT does not know this tool". An `allow` rule removes that approval only when its
tool matcher names the tool (`CronList`, `Cron*`); a rule without a tool matcher, or with
`*`, does not count here. So a tool that a newer Claude Code version adds does not run
unasked until an administrator has listed it, also when an "allow everything" rule
exists. OpenCode and Pi runs are unchanged: there an unknown tool is
a write and follows the autonomy level and approval mode.

**Approval binding.** Every `/policy` response carries `argumentsHash`
(SHA-256 of the tool name plus canonical JSON arguments, keys sorted), and the approval
records it. Hooks send the hash of the arguments they will execute; the broker rejects a
mismatch, and the OpenCode plugin re-checks the hash on the input at execution time and
refuses to run if it changed. The Pi extension API cannot re-check after the hook returns,
so Pi relies on the broker-side check.
