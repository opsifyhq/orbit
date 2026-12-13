# 0018 — Worker tool palette: a pinned catalog delivered at launch

- Status: Accepted and implemented (rollout steps 1–3 and the section 5 approval rules).
  Image volumes (section 3) remain a later option.
- Date: 2026-12-08

## Context

An agent's skills often assume command-line tools: `kubectl` and `helm` for cluster work,
`tofu` for infrastructure, `jq`, `rg` and `nc` for everyday scripting. Today a worker has
whatever its image contains:

- **Mock worker image:** `curl`, `git` and `procps`.
- **OpenCode and Pi images:** the same, plus `gh` and `glab`, each checksum-pinned in
  `versions.json`.
- **Anything else:** needs a custom image. The profile only names the image; ORBIT cannot
  tell what is in it.

Three facts limit the options:

- **Nothing can be installed at runtime.** Launcher-started workers run non-root (UID
  10001), with every capability dropped, no privilege escalation and the default seccomp
  profile. The launcher's admission policy enforces this on Kubernetes, and the Docker
  sandbox flags do the same on Docker. `apt-get` or `sudo` at startup cannot work, and
  should not: every binary in a worker image is pinned and verified at build time.
- **Nothing matches skills to the tools they need.** A skill that runs `helm` is claimed by
  any worker on the right harness, and then fails mid-run.
- **Workers already report capabilities, and claims already filter on them.** A worker
  sends the broker connectors it supports. It only claims an execution if the agent
  version binds no broker connector outside that list (`claim_next_queued_with_capabilities`).

Shell tools also matter for governance:

- **Shell calls go through the broker.** Native shell calls (`bash`, `shell`) from OpenCode
  and Pi are checked by the broker's policy endpoint as `external_side_effect`.
- **Autonomy levels already gate them.** At L1/L2 both adapters hide or deny the shell
  entirely. Above that, the autonomy level and the approval mode decide.
- **Rules can match the command.** A tool policy rule's `commandRegex` can deny or require
  approval for a command such as `kubectl delete` or `tofu apply`. An approval is bound to
  the exact command. This is best effort, not a sandbox.

What the broker cannot do is see inside a command. A credential in the worker's
environment (a kubeconfig, a cloud token, `GH_TOKEN`) is used outside connector capability
allowlists and per-capability audit. [CLI tools](../guide/cli-tools.md) already warns about
this for `gh` and `glab`.

## Decision

### 1. A curated tool catalog is a contract

- `crates/orbit-contracts` gains a `WorkerTool` descriptor with these fields:
  - `slug`, name and description;
  - pinned version (the download URL and the SHA-256 for each architecture, amd64 and
    arm64, live in `versions.json` and the tools image build, not in the descriptor);
  - licence;
  - the binaries it provides;
  - a risk class: `utility` (`yq`) or `infrastructure` (`kubectl`, `helm`, `tofu`);
  - optional suggested tool policy rules, for example "require approval for
    `kubectl (apply|delete|patch|scale|drain)`".
- The catalog's source of truth is `versions.json`, extended the way `gh` and `glab`
  already are. `scripts/check-external-versions.mjs` and `scripts/sync-external-versions.mjs`
  cover it, so a pin can't drift.
- Only static, self-contained binaries go in the catalog. A tool that needs a runtime (Python,
  Node) or shared libraries is a custom image. The core tools of section 2 (and `curl`)
  are Debian packages in the harness images, so they are not in the catalog; the first
  catalog is `yq`, `kubectl`, `helm` and `tofu`.
- `GET /api/v1/worker-tools` lists the catalog. The catalog is fixed per ORBIT release:
  upgrading ORBIT upgrades the tools. There is no per-profile version choice.

### 2. A small core set ships in every harness image

`ripgrep`, `jq` and `netcat-openbsd` are added to the OpenCode and Pi images, next to
`curl` and `git`. They are small, generally useful, and need no credentials. They're
installed from the pinned Debian base, as `curl` and `git` are today.

### 3. Profiles pick tools; the launcher delivers them

- **Profiles choose tools.** A worker profile gets `tools: string[]` (catalog slugs). It is
  validated against the catalog and against an installer allowlist (`ORBIT_WORKER_TOOLS`,
  Helm `launcher.tools.allowed`). The default allows `utility` tools. `infrastructure`
  tools are offered only when the installer allows them.
- **Infrastructure tools need Owner or Admin.** Adding one to a profile takes the role that
  binding a new harness auth Secret already takes.
- **One tools image carries the binaries.** It is published with each release as
  `orbit-worker-tools:<version>`, and has every catalog binary under
  `/opt/orbit/tools/<slug>/`. Its build verifies every checksum and it runs as UID 10001.
  It is based on the same pinned `debian:bookworm-slim` as the worker images, because the
  copy script (`orbit-copy-tools`) needs `sh`, `cp` and `cmp`; it never runs in the worker
  container itself.
- **On Kubernetes, an init container copies them.** It runs from the tools image with the
  same restricted security context and copies the selected tools into an `emptyDir`. The
  worker container mounts that read-only at `/opt/orbit/bin`, first on `PATH`.
  - The admission policy already checks init containers.
  - The image uses the launcher's prefix and pull Secret.
- **On the Docker and local targets, a volume carries them.** The launcher fills a
  volume with a one-shot container (same sandbox flags, no network) and mounts it
  read-only into the worker. The volume is shared by every launch with the same tools
  image and tool set, rather than one per launch: single-execution containers are pruned
  by `docker container prune`, which leaves volumes behind, so per-launch volumes would
  leak. A shared volume is bounded by the number of tool sets, carries the
  `orbit.worker-tools` label, and the copy renames each file into place so a running
  worker never sees a half-written binary.
  - With the per-execution Docker driver, the worker mounts the same volume, named in its
    environment, into each execution container.
- **Self-bootstrapped workers are unchanged.** The bootstrap output shows the extra step
  for the selected tools (an init container or a volume). Otherwise the operator bakes the
  tools into their own image.
- **Image volumes may replace the copy later.** Kubernetes image volumes and Docker's
  `--mount type=image` would let the tools image mount without a copy. That becomes
  possible once every supported cluster and engine has them; the contract does not change.

### 4. Workers report tools; requirements gate claims

- **Workers detect and report tools.** At startup a worker looks for catalog binaries on
  `PATH`, wherever they came from (base image, tools volume, custom image). It reports
  `tools: [{ slug, version }]` in its heartbeat (step 1); step 3 adds it to claim
  requests. Live workers show the list next to their connectors.
- **Skills declare what they need.** A skill names the tools it needs in its SKILL.md
  frontmatter, using the Agent Skills `metadata` map:
  `metadata: { orbit-requires-tools: "kubectl helm" }`. Skill Studio edits it as a tool
  picker, not free text.
  - An agent version can declare `requiredTools` too, for needs that come with no skill.
- **Executions take a snapshot of what they need.** When an execution is created, ORBIT
  stores `required_tools`: the union of its agent version's tools and the tools of the
  skills on the agent version and on the run (a team step's skills, or skills given with
  the run). Skills on a worker profile are left out: which profile runs the execution is
  not known when it is created, so the worker editor warning covers them instead.
- **Claims check the snapshot.** A worker claims an execution only if every required tool
  is on its reported list.
  - Workers that report no tools (older versions) claim only executions that need none.
  - Requirements are opt-in, so existing runs are unaffected.
  - A worker that hands each execution to a container (the Docker execution driver) is
    judged by its own tools. The container gets the same tools volume, and checks again
    before the harness starts.
  - A run given straight to a launched single-execution worker skips the claim query. The
    worker compares the snapshot with what it detected and fails the run with the missing
    tools named, instead of letting the agent find out halfway.
- **Missing tools are visible before a run is stuck.**
  - The worker editor warns when a skill on the profile, or on an agent it claims, needs a
    tool the profile doesn't provide.
  - A queued execution that no live worker can claim says which tools are missing.

### 5. Credentials stay where they are

The palette provides binaries, never credentials. A credential still comes only from an
environment mapping (connection or stored secret) or a harness auth Secret.

When a profile has an `infrastructure` tool and a mapping that carries a credential, the
editor:

- shows the same warning `gh` and `glab` get;
- offers to add the tool's suggested policy rules, so destructive commands need approval.
  Implemented as org-wide `require_approval` rules with `tool: bash` and the tool's
  `commandRegex`. The `tool` scope is required: a `commandRegex` rule fails closed, so
  without it the rule would also stop every call that carries no command. Adding them
  needs `settings:write`, like any tool policy; an editor without it sees the patterns to
  pass on. A rule already in place (same shell scope and pattern) is not added twice.

The [Kubernetes connector](../guide/kubernetes-connector.md) remains the governed path for cluster
actions. `kubectl` in a worker is the escape hatch.

## Alternatives considered

- **Install at startup** (`apt-get`, `curl | sh`, language package managers): needs root
  or a writable system, needs network at startup, and the versions are not pinned.
  Rejected.
- **Image variants per tool set** (`orbit-worker-opencode-k8s`, `…-iac`): simple to run, but
  the number of combinations grows with every tool, and each one is another image to build,
  scan and publish. Kept only as the custom-image escape hatch.
- **One image with every tool:** no delivery mechanism needed, but about 200 MB more per
  worker. It would also put infrastructure tools on every worker, including those that run
  untrusted task input, which goes against least privilege. Rejected.
- **Free-form binaries (any URL plus a checksum on the profile):** turns profile editors
  into a supply chain. Rejected for v1. A custom image covers it with the operator's own
  review.

## Consequences

**Contract and data**
- New contract types, an API endpoint and OpenAPI schemas.
- Migrations add `worker_profiles.tools` and `required_tools` on `executions`, `skills`
  and `skill_versions`.
- Skill and agent-spec validation learns the new requirement fields.

**Images and supply chain**
- A new release image, `orbit-worker-tools`. The build, push, deploy and version-check
  scripts all cover it.
- Its pins follow the existing rules: checksum per architecture, checked in CI, raised by
  `check-updates`.

**Launch**
- Kubernetes launches gain an init container.
- Docker and local launches gain a volume and a one-shot copy before the worker starts.
- The tools add to launch time and workspace disk: about 100 MB for `kubectl`, `helm` and
  `tofu` together.

**Security posture: unchanged**
- Workers stay non-root with no privilege escalation, and the tools are read-only.
- The tools image runs under the same rules.
- Shell use stays under autonomy levels, approvals and `commandRegex` rules. Command-level
  classification stays best effort.

**Rollout, in three independently useful steps**
1. Core tools in the harness images, and workers reporting their tools (shown on Live
   workers, no claim filtering). Implemented: `orbit_contracts::KNOWN_WORKER_TOOLS`, the
   heartbeat's `tools` field and `worker_heartbeats.tools`.
   Since #703 `cargo` is a reported tool as well: the fixed `cargo-test-v1` check
   starts it, and a team's readiness says which worker has it. A worker reports it
   when its image holds it; no ORBIT worker image ships a Rust toolchain.
2. The catalog, the tools image, launcher delivery, the profile field and the editor's
   tool picker. Implemented: `orbit_contracts::WORKER_TOOL_CATALOG` and
   `WorkerToolPolicy`, `versions.json` `workerTools` (amd64 and arm64 checksums),
   `deploy/docker/worker-tools.Dockerfile`, `worker_profiles.tools`,
   `GET /api/v1/worker-tools`, and the launcher's init container and Docker volume.
   Section 5's suggested rules are added with one click (see below).
3. Tool requirements on skills and agents, the execution snapshot, claim filtering and the
   editor warnings. Implemented: `AgentSpec.requiredTools`, versioned
   `skills.required_tools` (a skill's checksum changes only when it has a requirement),
   SKILL.md `metadata.orbit-requires-tools` on import and Markdown export,
   `executions.required_tools`, the claim request's `tools`, the worker's check before the
   harness starts, the Skill and Agent Studio pickers, the queued-run notice and the
   worker editor warning. The skill's `requiredTools` field is the source of truth;
   `orbit-requires-tools` is translated only at the SKILL.md import and export boundary,
   not read from frontmatter stored in a skill's content. A requirement names any tool workers report
   (`orbit_domain::WORKER_TOOL_SLUGS`), not only catalog tools. The editor checks the
   profile's skills and, when it is limited to selected agents, theirs; for a profile with
   its own image it says the tools are unconfirmed.

**Open questions**
- Should `infrastructure` tools also need an explicit per-agent grant (like connector
  bindings), not only a profile choice?
- Should the suggested policy rules be applied automatically when the tool is selected, or
  only offered?
