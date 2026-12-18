# 0020 — One delivery contract for GitHub pull requests and GitLab merge requests

Status: accepted (#694). Extends [ADR 0019](0019-github-completion.md), which
stays in force for version 1 records.

## Context

ADR 0019 and the changes behind it (#681, #683, #684, #685, #686, #687, #688,
#689, #690, #691) built a chain of evidence for one provider: a frozen policy,
check receipts, a reviewed change, write receipts, a verified pull request, a
delivery result, issue synchronization and recovery. Every link names GitHub
in its types, its tables or its queries.

Self-managed GitLab must get the same guarantees (#692). Three things in
version 1 do not carry over:

- **Identity is a path.** A snapshot stores `owner/repo` and an issue number.
  It does not store which GitHub that is, and it has no identifier that
  survives a rename or a transfer. On GitLab the same project path and the
  same issue IID exist on every instance, and projects sit under nested groups.
- **The credential is part of the record.** The snapshot names its connection.
  When that connection is deleted the attempt cannot be read again (the dead
  end recorded for #663), although the work itself has not changed.
- **Nothing says what is guaranteed.** The GitLab connector can already create,
  approve and merge merge requests. None of the properties above has been
  tested for it. Nothing in the platform stops a GitLab task from looking like
  verified work.

Version 1 types refuse unknown fields, and a stored snapshot is captured again
and compared for equality on every read. A field added to them would break
stored runs and workers that are still running.

## Decision

1. **Work has an identity of its own**: tenant (the organization id), code host instance, the
   provider's stable repository id, and the issue number or IID. The path is
   kept for display and for addressing the API and is not the identity. The
   connection is a separate fact.
2. **An attempt has a binding** that adds the goal, the policy version and
   hash, and the attempt. Its digest is what version 2 evidence carries.
3. **Guarantees are named and declared.** Each link of the chain is one named
   guarantee, owed by the control plane's adapter for the code host or by the
   worker. One pure function decides, before dispatch, whether everything a
   goal requires is guaranteed. Nothing is inferred from a version string or
   from the existence of a connector tool.
4. **Version 2 is a record beside version 1.** Version 1 records are read as
   they are and mapped to the identity they had. They keep the status the
   version 1 evaluator stored and gain nothing.

This change adds the types, the rules and their tests. It changes no adapter,
table, handler or worker. The wiring is listed under [What follows](#what-follows).

## Identity

`orbit_domain::work`.

| Type | Holds | Rule |
| --- | --- | --- |
| `CodeHost` | `kind` (`github`, `gitlab`) and `origin` | Derived from the connection's `baseUrl`. `https://api.github.com` is `https://github.com`; a trailing `/api/v3` (GitHub Enterprise Server) or `/api/v4` (GitLab, also under a relative URL) is dropped. Any other base is kept as written |
| `RepositoryRef` | instance, stable `id`, `path` | GitHub: `owner/name`. GitLab: two to twenty-one segments. `id` is the GitHub repository database id or the GitLab project id |
| `WorkItemRef` | tenant, repository, issue | `issue` is the GitHub number or the GitLab IID, scoped to the repository |
| `ChangeRequestRef` | target repository, source repository, number | The pull request number or merge request IID, scoped to the target |
| `Revision` | base ref and SHA, head ref and SHA | Full object ids |

Sameness is decided by the platform, never by an adapter:

| Case | Result |
| --- | --- |
| Same instance, same id, other path (renamed, transferred to another group) | Same |
| Same instance, same path, other id (deleted and created again) | Different |
| Same id and IID on another instance | Different |
| Same IID in another project | Different |
| Another tenant reaching the same project | Different |
| Both sides path-only (version 1) | Compared by path without case, as version 1 did |
| One side stable, one path-only | Unknown. Treated as not the same wherever trust is granted |
| Change request whose branch is in another repository (a fork) | Not supported, refused |

Only spellings known to be one instance are merged. Two spellings the rule
does not know stay two instances: work is then not recognized across them,
which fails closed. Two instances never become one.

`WorkItemRef::ownership_key` is the key one owner of a piece of work is
recorded under, whatever connection reached it. It exists only for a stable
reference. The work-source dispatcher stores it with every claimed item and a
unique index over it lets one team of an organization hold an issue (#700). The
key names the organization, so organizations and separate installations do not
share ownership; between them the claim label is the only signal. The label
plans for a claim and a release (`orbit_contracts::source_claim`) name single
labels and no provider. See
[Source claims](../architecture/agent-teams.md#source-claims).

## Binding

`orbit_contracts::binding::DeliveryBinding`, version 2, stored in the run
input as `deliveryBinding`.

| Field | Meaning |
| --- | --- |
| `work` | The `WorkItemRef`. The repository id is required |
| `goal` | `read_only`, or `tested_change` with base branch, head prefix and required checks |
| `policyVersion`, `policyHash` | The policy the goal was read from, as stored, so a later edit of the team is not this run's policy |
| `attempt` | The team run |
| `connectionId` | The credential used. Not part of either digest |

- `resource_digest` covers tenant, instance, repository id, issue, goal and
  policy. It leaves out the path and the connection: a rename or a replaced
  connection does not change it.
- `attempt_digest` adds the attempt. Version 2 evidence carries it.
  `BoundChange` (a change request with its revision) is the first such record:
  `belongs_to` refuses it for another attempt, another project with the same
  IID, another instance, another tenant, a fork, branches the policy does not
  name and abbreviated object ids.
- A run carries one contract. An input with both `completionSnapshot` and
  `deliveryBinding` is refused.

The remaining version 2 evidence (check reports, proposals, review evidence,
write receipts) gets the same `attemptDigest` in the change that moves each to
version 2, as a new versioned type. The version 1 types are not edited.

## Guarantees

`orbit_domain::guarantees`.

| Guarantee | Owed by | Proven for GitHub by |
| --- | --- | --- |
| `frozen_policy` | Adapter | #654 / #681 |
| `source_pagination` | Adapter | #660 / #686 |
| `claim_recovery` | Adapter | #661 / #687 |
| `check_receipts` | Worker | #655 / #683 |
| `exact_review` | Worker | #656 / #684, #659 / #688 |
| `write_receipts` | Worker | #657 / #685 |
| `remote_verification` | Adapter | #657 / #685 |
| `authoritative_issue_links` | Adapter | #657 / #685 |
| `issue_sync` | Adapter | #662 / #690 |
| `write_recovery` | Adapter | #663 / #691 |
| `stable_identity` | Adapter | Nobody yet. Version 2 only |
| `broker_only_writes` | Worker | #703, for GitHub and GitLab. See [Broker-only access](#broker-only-access-703) |

- `adapter_guarantees(github)` is every adapter guarantee except
  `stable_identity`. `adapter_guarantees(gitlab)` is empty. A guarantee is
  added for GitLab by the change that proves it (#695 to #702), never before
  (rule 6 of AGENTS.md).
- A read-only goal requires `frozen_policy`, `source_pagination`,
  `claim_recovery`, `issue_sync` and, since #703, `broker_only_writes`. A tested
  change requires all version 1 guarantees. Version 2 also requires
  `stable_identity`. Until #703 a read-only goal needed nothing from the worker;
  it now needs a worker that keeps the code host's credential away from the
  agent, because "it wrote nothing" is only known when it could not.
- A worker declares its guarantees per code host:
  `{"version": 2, "codeHosts": {"github": ["check_receipts", "exact_review", "write_receipts", "broker_only_writes"]}}`.
  The wire names say `codeHost`, not `provider`: "provider" already means a
  model provider in the API.
  The declaration is optional on the wire. Absent, of another version than this
  build's, or for another code host, it is empty. The version is raised when a
  guarantee comes to mean more than it did, because the names stay the same:
  version 1 was the inventory of the worker's home, version 2 (#703) adds the
  keychain test. Only the exact version is credited. A name this build does not know is
  dropped; an unknown code host is kept and never looked up. A worker cannot
  declare an adapter guarantee. Beside `codeHosts` a worker may send `serves`
  (`["stores-evidence"]`, [ADR 0029](0029-typed-artifacts.md)): what it can do for a
  run that is not a guarantee for a code host. Adding it did not raise the version,
  because the guarantees mean what they did and a raise would pause all work under a
  completion policy until every worker is replaced.
- `negotiate` returns the missing guarantees with the party that owes each.
  When only the worker is short, another worker may do and the work waits, as
  work that needs a tool waits for a worker that has it (ADR 0018). When the
  adapter is short `negotiate` refuses with the list; since #695 the run still
  starts and its result is capped at `unverified`, so a missing adapter
  guarantee bounds the result and never blocks dispatch.

## Broker-only access (#703)

Decisions in this section were taken on the maintainer's behalf.

`broker_only_writes` means: the harness is handed no credential for the code
host, and none is stored where its command-line tools look by default. A
credentialed write can then only pass the broker, where policy and approvals
apply and the write is recorded. It is the worker's to guarantee, per code
host. It is not a sandbox; the limits are listed below.

**The ways a harness could reach the code host**, and what covers each:

| Way | Covered by |
| --- | --- |
| CLI tokens handed out by ORBIT (`allowGh`, `allowGlab`, environment mappings) | The control plane does not credit such a profile; a team mapping refuses the run; a variable carrying the connection's credential refuses the context |
| Inherited environment | The harness environment is an allowlist (`PATH`, `HOME`, locale, CA bundles, `XDG_*`) plus what the run sets; the worker's token and API address never reach it. A code-host token in the worker's own environment is still a finding |
| Git credential helpers and stored logins | The worker's inventory of its home (below); the harness's Git runs without system and global configuration |
| Mounts | The worker's home directory is inspected. A credential mounted elsewhere is not found. Not covered |
| Harness tools | Connector tools come from the broker, narrowed to reads for `issue_read`. A native shell stays under tool policy and approvals, and has nothing to authenticate with |
| Network | Not policed. Not covered |

**What the worker inspects.** At startup, once, for GitHub and GitLab:

| Finding (`kind`) | Where |
| --- | --- |
| `environment` | The worker's own environment: `GH_TOKEN`, `GITHUB_TOKEN`, `GH_ENTERPRISE_TOKEN`, `GITHUB_ENTERPRISE_TOKEN`; `GITLAB_TOKEN`, `GITLAB_ACCESS_TOKEN`, `OAUTH_TOKEN`, `CI_JOB_TOKEN` |
| `netrc` | `~/.netrc`, `~/_netrc` |
| `git_credentials` | `~/.git-credentials`, `$XDG_CONFIG_HOME/git/credentials` |
| `ssh_key` | A private key in `~/.ssh` |
| `gh_login` | `gh`'s `hosts.yml` |
| `glab_login` | `glab`'s `config.yml` with a token |
| `os_keychain` | The operating system's keychain, tested in the environment a harness gets (below) |
| `harness_instances` | The worker keeps long-running harness instances (`ORBIT_WORKER_INSTANCES`): a harness is started once for many executions and is not given a run's Git settings |

A finding carries its kind, the code hosts it reaches and a variable name or a
path written with `~`. Never a value. At most 32 are reported.

**The keychain is tested, not assumed (#703).** `gh`, `glab` and Git's
`osxkeychain`, `manager` and `libsecret` helpers keep logins in the operating
system's keychain, and no file in the home shows it. The worker therefore tests
whether a keychain can be reached with a cleared environment and its own home, as a
harness would reach it. A keychain that is reachable, or that could not be ruled
out, is a finding for both code hosts, and the worker takes no work under a
completion policy.

| System | Test | Result |
| --- | --- | --- |
| macOS | `security default-keychain -d user`, which resolves the login keychain from the home directory. It reads a path, never an entry | No default keychain: none in reach. One exists: finding. The tool cannot be run: finding |
| Windows | None: the account's Credential Manager is always there | Finding. Run policy work in a container |
| Linux and others | A session bus socket in `$XDG_RUNTIME_DIR`; if there is one, the bus is asked (`dbus-send`) whether `org.freedesktop.secrets` runs or can be started | No bus: none in reach. A bus without that service: none. The service, or a bus that cannot be asked: finding |

A worker's home that is a new directory (a container, a dedicated account, the
review journeys) has no keychain on macOS. A worker started from a person's own
desktop session has one and is refused, with this reason in readiness.

**What the worker declares.** All four worker guarantees for both code hosts,
minus `broker_only_writes` for a code host a finding reaches. It sends the
declaration and the findings with each heartbeat, the declaration with each
claim, and in the `x-orbit-worker-guarantees` header each time it fetches an
execution's context. The header is what covers a worker that was started for
one execution and never claims, and the container of the Docker driver, whose
harness runs elsewhere than the worker that claimed.

**What the control plane credits.** Less than declared when it would itself
hand the harness a credential: a worker profile with `allowGh` or `allowGlab`,
with an environment mapping that sets one of the variables above, or with one
that maps a variable of any name to a connection of that code host, is not
credited with `broker_only_writes` for that code host, whatever the worker
says. The work then waits for another worker; it is not claimed and refused.

**Dispatch.** When a run under a completion policy starts, what it asks of a
worker is frozen with it as `host:guarantee` entries (`workerRequirement` in
the run input), copied to each of its executions (`requiredGuarantees`), and a
claim takes an execution only when the worker's credited declaration covers
all of them. The credited declaration is stored on the execution it takes
(`workerGuarantees`), and the evaluator uses the intersection over the run's
executions. A worker that fetches the context of an execution and does not
cover its requirement is handed nothing: the execution fails with the missing
guarantees before a task, a grant or a credential leaves the API.

Only the worker's side is a dispatch filter. A worker that lacks a guarantee
is replaceable, so the work waits. The adapter's side is the same for every
worker, so waiting would never end; it caps the result instead.

**Environment.** A team environment mapping that sets one of the variables
above, or that maps a variable of any name to a connection of the run's code
host, refuses the start of a policy run, and the build of the execution
context refuses it again. A variable of any name whose value equals the
credential of a connection of that code host, the run's own or any other of
the organization, refuses the context. Each names the variable and what to
change; nothing is stripped in silence, and no value is repeated.

**Profiles of a run.** From the goal: `issue_read` for a read-only goal,
`supervised_change` otherwise (`brokerOnly` in the execution context). Under
`issue_read` the bindings of the run's code host are narrowed to capabilities
with a read effect before the context is built, so the broker offers no write,
whatever the agent and the connection allow.

**Git for the harness.** For a policy run the worker starts the harness with
`GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL` pointing at a file with an
identity only (or `/dev/null`) and `GIT_TERMINAL_PROMPT=0`, and fails the run
when a variable it was told to set is one of those above. The worker's own Git
commands get the connection's credential through `GIT_ASKPASS`, as before; it
is not in the remote URL or in the checkout.

**Readiness.** `GET /api/v1/agent-teams/{id}/readiness` reports, before any
work starts: the instance the connection names and whether it names one; the
connection's allow-list; the profile; whether a result can be verified and
which guarantees are missing, with who owes each; what the code host says the
credential may do, read with one request (`sufficient`, `insufficient`,
`refused`, `unreadable`, `unknown`, `not_checked`); what the broker would
decide for the first agent's reads and writes; each required check with the
tool it starts; each worker with what keeps it from the work; and a list of
problems, each blocking or not, with what to do. It reads and never writes,
and it does not repeat a credential. Someone who may see the team and not its
connection is shown nothing of the connection, and the code host is not asked
on their behalf.

A GitLab completion policy is not started on a connection without a
`baseUrl`: the public default would be sent the credential of what is far more
often a self-managed instance nobody named. GitHub keeps GitHub.com as its
documented default and readiness says when it is in use. The GitLab issue
guide follows the same rule, in the page and in the worker, and recognises
the issue it asked for by the project's own reference (`group/project#7`),
which does not depend on the address the instance is reached at.

**Existing work.** Enforcement applies to executions with a non-empty
`requiredGuarantees`. Executions queued before the upgrade have none and run
as before. A GitHub version 1 run is evaluated as before; what it needs of a
worker is now also a condition for being claimed.

**Limits.**

- The keychain test says whether a keychain is in reach, not what it holds: a
  reachable keychain without any code-host login still costs the guarantee. A
  keychain outside the default one (a second keychain file on macOS that a tool is
  pointed at by name) is not found. Workers built before this test declare
  version 1 and are credited with nothing (see Rolling upgrade).
- It is not a sandbox. Network egress is not policed: an agent that brings its
  own credential (in a prompt, a skill, a repository file) can use it. A
  process that reads the worker's memory or environment (`/proc/<pid>/environ`
  of the same user) can find what the worker holds while it holds it.
- A long-running harness instance (`ORBIT_WORKER_INSTANCES`) is started once
  and is not given the per-run Git environment. A worker that keeps instances
  therefore does not declare `broker_only_writes` and takes no policy work.
- **The network and credentials mounted outside the worker's home are not ruled
  out, and work under a policy is not refused for that reason** (decided by the
  maintainer on 13 December 2026, #703). A worker cannot list what a harness with a
  shell could find on the machine or reach over the network, so a refusal on these
  grounds would refuse every worker, the shipped container included. They are
  limits of `broker_only_writes`, not findings:
  - the guarantee covers the worker's home, its environment and the operating
    system's keychain, as tested above;
  - whoever runs a worker keeps code-host credentials out of every other path its
    account can read, and decides what it can reach over the network. The container
    image and a network policy are the means for that
    ([disconnected Kubernetes](../development/disconnected-kubernetes.md)).
- The inventory runs at worker start. A credential placed in the home later is
  found at the next start.
- Check runtimes are reported in readiness. They are not a claim filter:
  a check whose tool is missing ends as not run, as before.
- The permission read uses each provider's documented fields
  (`permissions.pull/push`; `permissions.project_access` and `group_access`).
  The shapes were read from documentation and exercised against stand-ins, not
  against a live instance. A group lookup checks visibility and identity within the connection scope. Each project still needs its own access check.
- Other callers still fall back to the public host when a connection names
  none: the worker's GitHub and GitLab clients and Git remotes, the
  dispatcher's source scans, issue synchronization and delivery reads. The
  offline profile (#706 to #711) is where that fallback is removed or made
  explicit.

## Version 1 records

| Record | Read as |
| --- | --- |
| Run with a valid `completionSnapshot` | `EvidenceBasis::GithubV1`. Identity: GitHub, the instance of the snapshot's connection, path, no stable id. With the connection gone the instance is unknown and no identity is produced |
| Run without one | `EvidenceBasis::Legacy`: before ADR 0019, a direct start, a source without a policy |
| Snapshot that does not parse or does not match its item | An error. Never legacy |

What a stored run may be shown as (`EvidenceBasis::status`):

| Basis | Stored delivery result | Reconciled by an operator (#663) | Status |
| --- | --- | --- | --- |
| `GithubV1` | `completed` | Either | Verified, as version 1 |
| `GithubV1` | Any other | Yes | Accepted by an operator. Not the same claim as verified: the stored result and the resolution both stay on record |
| `GithubV1` | Any other | No | Not verified |
| `GithubV1` | None (the worker sent no receipts, the run never finished) | Either | Not verified |
| `Legacy` | Any | Either | Not verified |

A snapshot alone proves nothing. A result is never recomputed under newer
rules. No stored run is a version 2 result, and a version 1 identity cannot
be stored as a version 2 binding.

The files in `crates/orbit-contracts/tests/fixtures/github-v1` are the stored
shapes, written by hand from the version 1 types with invented values (they
are not captured from a database). The contract test reads each with the
current types and writes it back unchanged, shows that each type refuses an
added field, and pins the digest of the proposal, because approvals store it.

## Inventory

Every merged piece of the GitHub chain, and what it is under this decision.
"Shared" is an invariant both providers must meet. "Provider detail" stays in
the adapter.

| Merged piece | Kind | Shared invariant | Provider detail | Moves in |
| --- | --- | --- | --- | --- |
| `GithubCompletionPolicy`, `GithubGoal` (domain) | Type | `Goal`: read-only or tested change with base, head prefix, checks | Names only | #695 |
| `GithubCompletionSnapshot`, run input `completionSnapshot` | Type, record | `DeliveryBinding` | Key format `owner/repo#n`; two-segment path | #695 |
| `DeliveryEvidence`, `evaluate`, `Delivery`, `NextAction`, `Requirement` (domain) | Rule | The one evaluator. Already free of provider calls | `ConfirmedPull` naming | #695 |
| `CheckPlan`, `CheckReport`, `execution_checks` | Type, table, worker | Checks prove one commit and tree for one attempt | None. Repository is a path in version 1; version 2 (`BoundCheckPlan`, `BoundCheckReport`, three new columns) names the attempt digest, instance and project id | #696, done for GitLab |
| `GitProposal`, `ConsumeProposal`, approvals' requested action | Type, record, worker | Approval bound to exact objects, consumed once | `repository` as path; `operation` names. Version 2 (`BoundProposal`, read through `Proposal`) adds the instance, project id and attempt digest | #697, done for GitLab |
| `ReviewEvidence`, `approval_review_evidence`, `POST /worker/executions/{id}/review-evidence`, `GET /approvals/{id}/review` | Type, table, API | The reviewer sees the exact change approved | None. The upload accepts either proposal version; the review names `codeHost`, `instance` and `repositoryId` | #697, done for GitLab |
| `GithubWriteIntent`, `GithubWriteConfirmation`, `PullIdentity`, `github_write_receipts`, `POST /worker/executions/{id}/github-writes` | Type, table, API, worker | Intent before the write, confirmation after; refused when the intent cannot be recorded | Capability names `repo.push`, `pulls.create`; pull request id. Version 2 (`BoundWriteIntent`, `BoundWriteConfirmation`, `ChangeRequestIdentity`, `bound_write_receipts`, `POST /worker/executions/{id}/bound-writes`) names the instance, project id and attempt digest | #698, done for GitLab |
| `github_delivery_verifications`, `GET /team-runs/{id}/delivery`, `POST …/delivery/verify` | Table, API | The change request and revision are read back before they count; the issue link is the provider's closing reference | GraphQL query, token permissions, settle time. For GitLab: REST reads by project id, `closes_issues` under the project's default branch and auto-close setting, `bound_delivery_verifications`, the same two routes | #698, done for GitLab |
| `DeliveryResult`, `team_runs.delivery`, `team_queue_items.delivery`, `next_action` | Type, columns | One stored decision per attempt, never recomputed | None | #695 |
| Work-source scan and cursor (`work_source_page`, `work_source_not_before`) | Rule, columns | Bounded scan that does not starve on ineligible records | Listing endpoints, page size, throttling headers | #699 |
| Source claims (`claim_state`, `claim_attempts`, `source_connection_id`, `owner_key`, `release_state`), `orbit_contracts::source_claim` | Columns, rule | No task starts before its claim is confirmed; one owner per issue in an organization; a cancelled claim is released or kept with a reason | Where the repository id comes from; label writes by name | #699, #700 done against stand-ins |
| `IssueSync`, `SyncOperation`, `team_issue_sync`, `GET /team-runs/{id}/issue-sync`, `POST …/retry` | Type, table, API | Comment and labels are separate, resumable, and touch only what the platform owns | Comment marker placement; notes versus comments; label API | #701 |
| `orbit_domain::recovery`, `team_run_resolutions`, `recovery_hold`, `GET/POST …/queue/{item}/recovery` | Rule, table, API | An attempt that wrote and did not complete holds the item until resolved against the remote. The rule takes the code host as a fact and words its reasons with it | Branch and change request reads | #702 done against stand-ins |
| Worker broker tool specs and client (`broker.rs`, `github.rs`, `git.rs`) | Worker capability | The worker guarantees it declares | Everything else | #696 to #698, #703 |
| Web: `delivery-result`, `issue-sync`, `git-review`, `queue-recovery`, team form policy fields | UI | Show the stored decision and its requirements; offer only actions the rule allows | Wording ("pull request", "GitHub"), links to the code host | With each of the above |
| OpenAPI schemas of the above | API | Unchanged for version 1 | New schemas for version 2 | With each of the above |

Provider-specific queries and permissions stay in the adapters
(`crates/orbit-api/src/github_delivery.rs`, `work_sources.rs`, the worker's
clients). The evaluator in `orbit_domain::completion` stays the only place a
delivery is judged.

## Rolling upgrade and rollback

Nothing in #694 alters behaviour. #695 is the first build that captures a
binding, for GitLab sources with a completion policy; the rules below bind it
and the changes after it.

- **Order.** Upgrade the API first, then the workers. The claim request does
  not refuse unknown fields, so an older API ignores a declaration and a newer
  API reads a missing one as empty.
- **Old workers.** Since #703, policy work is not handed to a worker that
  declares none of what it needs. It waits for one that does, and the queued
  run and the team's readiness say so. This is a behaviour change: before,
  such work was dispatched and ended unverified. It includes read-only
  policies and GitHub version 1 policies, which now need `broker_only_writes`.
  Work without a policy is dispatched as before, and so is every execution
  queued before the upgrade. During the upgrade window policy work waits until
  at least one upgraded worker with nothing in reach claims for the team's
  target.
- **Declaration version 2 (#703, decided by the maintainer on 13 December 2026).**
  A worker built before the keychain test declares the same names as one that
  ran it, so the version was raised and the older declaration counts as none.
  A pause in policy work during the upgrade is accepted for that.
  1. Upgrade the API. From then on every worker of the older build is refused
     policy work: runs under a completion policy stay queued, nothing is
     dispatched and nothing fails. Work without a policy runs as before.
  2. Replace the workers. The first worker of the new build with nothing in
     reach takes the queued work; no run has to be started again.

  While it waits, the queued run says that the online workers were built before
  this ORBIT version, and the team's Readiness card says for each such worker to
  replace it (`declaration: older` in the API). The other order also pauses the
  work, and less clearly: an older API reads version 2 as unknown, credits
  nothing and has no words for the reason. Keep to API first.
- **Workers with a login in reach.** A worker run from a developer's home
  directory, or under a profile that gives `gh` or `glab` a token, no longer
  takes policy work for that code host. Workers shows what each one found.
- **Enforcement** lands with the worker declaration in the same release and
  after it in code order: #703 adds the declaration to the claim and the
  filter to dispatch together, so no release has the filter without workers
  able to pass it.
- **Rollback.** An API rolled back to a build from before version 2 does not
  know `deliveryBinding`. It treats such a run as one without a policy: the
  item is closed on how the process ended, labels are written, and no hold is
  set after a write. That is not safe. Finish or cancel every version 2 item
  before rolling the API back past the first build that captures a binding
  (#695); that build is the rollback limit for version 2 work. Version 1 runs
  are unaffected by a rollback. A worker rolled back stops declaring and gets
  no policy work.
- **Mixed API replicas (#695).** The same holds while old and new API replicas
  run side by side. An older replica's reconciler takes a version 2 run for one
  without a policy and may close it as succeeded with the done label, and it
  cannot read a stored `unverified` result, so it ignores it. The first
  decision stored wins and is not rewritten, but labels and the item's status
  may already be wrong. Do not set a completion policy on a GitLab work source
  until every API replica runs a build with #695. No GitLab source can have one
  before that build, so an upgrade by itself creates no version 2 run.
- **Check receipts (#696).** The execution context gains `boundCheckPlan` and
  the worker API gains `POST /worker/executions/{id}/bound-checks`. A worker
  from before #696 ignores the field and runs no checks for a version 2 run;
  the run then has no receipts and nothing is proven. A newer worker with an
  older API gets no plan and behaves as before. `execution_checks` gains
  nullable columns only; an older API replica still reads every row.
- **Exact review (#697).** The execution context gains `deliveryAttempt`, and
  approvals and the review-evidence upload accept a version 2 proposal. No
  table changes. A GitLab commit, push or merge request approval without a
  version 2 proposal is refused, so a worker from before #697 cannot ask for
  one: upgrade workers with or before the API. Pending GitLab approvals of
  these operations recorded before the upgrade can only be rejected.
  `GET /approvals/{id}/review` gains three fields; `pnpm api:generate` was
  run.
- **Write receipts and verification (#698).** The worker API gains
  `POST /worker/executions/{id}/bound-writes`, and two tables are added
  (`bound_write_receipts`, `bound_delivery_verifications`). Upgrade the API
  and the workers together: a worker with #698 refuses its own GitLab pushes
  and merge requests when the API cannot record the intent, and a worker from
  before #698 writes without receipts, which a current API reports as an
  unrecorded write (`uncertain`) when the write was approved. This replaces
  the order given for #697 for GitLab writes. `GET /team-runs/{id}/delivery`
  and `POST …/delivery/verify` keep their shape and now also answer for a
  version 2 run. An older API replica never reads the new tables.
- **Migrations** are append-only (rule 7). Version 2 records get new columns
  or tables. `github_write_receipts`, `github_delivery_verifications` and the
  version 1 columns are kept and are not rewritten or backfilled: there is no
  stable id to backfill them with.
- **Generated client.** Version 1 schemas keep their names and shapes.
  Version 2 adds schemas; `pnpm api:generate` is run by the change that first
  exposes one. This change exposes none, and the generated client is
  unchanged. The worker API is not part of the OpenAPI document, so #696 does
  not change it either.

## Tests

| Where | Covers |
| --- | --- |
| `orbit_domain::work` | Instance naming; paths per provider and nested groups; rename, transfer, recreated project, same IID across hosts and projects, wrong tenant, path-only comparison; forks |
| `orbit_domain::guarantees` | Wire names; unknown names and code hosts; GitHub accepted, GitLab refused; undeclared, foreign, future-version, partial and overreaching worker declarations; version 2 needs a stable identity; old evidence keeps its status; wait versus refuse |
| `crates/orbit-contracts/tests/shared_delivery_contract.rs` | Version 1 fixtures round-trip and refuse new fields; version 1 identity mapping; stored status; corrupt snapshot; two contracts in one run; pinned binding wire form and digest; digest stable under rename and credential change and different by tenant, instance, project, issue, attempt and policy; incomplete bindings; evidence that cannot move; version 2 check receipts prove one attempt, project, commit and tree (#696) |

## What follows

- #695 captures a `deliveryBinding` for GitLab queue items and runs the one
  evaluator for both providers. GitHub runs stay on version 1 snapshots (a
  decision taken on the maintainer's behalf, recorded in
  [ADR 0019](0019-github-completion.md#gitlab-policy-runs-695)). Done, with a
  result that is capped at `unverified` while GitLab guarantees nothing.
- #696 adds version 2 check plans and receipts (`BoundCheckPlan`,
  `BoundCheckReport`) and the worker runs them for GitLab policy runs. The
  receipts are evidence, listed in the result; they satisfy nothing until the
  delivered commit is read from GitLab (#698), and `adapter_guarantees(Gitlab)`
  is still empty. See
  [ADR 0019](0019-github-completion.md#worker-check-receipts-696).
- #697 adds version 2 proposals (`BoundProposal`) and reviews GitLab commits,
  pushes and merge requests as exact objects of one project and attempt. See
  [ADR 0019](0019-github-completion.md#review-of-the-exact-change-697).
- #698 adds version 2 write receipts and compares a GitLab delivery with the
  instance by project id. The evaluator's requirements are filled from those
  records; `adapter_guarantees(Gitlab)` is still empty, so the result stays
  capped. See
  [ADR 0019](0019-github-completion.md#write-receipts-and-reading-the-delivery-back-698).
- #701 and #702 add the version 2 evidence for issue synchronisation and
  recovery on GitLab. They declare no guarantee: `adapter_guarantees(Gitlab)`
  stays empty, and `stable_identity` is declared for neither provider.
- #700 uses `ownership_key`: one owner per issue across connections, label
  changes by name, and the release of a cancelled claim.
- #703 sends the worker declaration, enforces the worker's side of
  `negotiate` at claim and at the launch path, adds `broker_only_writes` and
  shows the result as provider readiness. Done; see
  [Broker-only access](#broker-only-access-703).
- #704 runs one conformance suite over both adapters
  ([Provider conformance](../development/provider-conformance.md)). Done,
  against stand-ins. It shows that the same evidence gets the same decision
  on both code hosts, and that the cap is the only difference. It declares no
  guarantee for GitLab: a stand-in pass is not a GitLab that was asked (a
  decision taken on the maintainer's behalf). The guarantees are declared by
  the change that shows them against a live instance (#679).

## Limits

- GitLab queue starts resolve the project id and capture a binding (#695).
  GitHub does not resolve a stable repository id yet and captures none. The
  types refuse a binding without the id.
- `from_api_base` normalizes text. It does not follow redirects or resolve
  aliases: two host names for one instance are two instances.
- A base URL with credentials, a query, or path characters other than
  letters, digits, `-`, `_` and `.` gives no instance, so no binding can be
  captured for a connection configured that way. Connection validation
  accepts more than this today. Since #695 a queue start on such a connection
  is refused with the reason when a policy is set; saving the team is not.
- A version 1 record whose connection was deleted has no known instance.
- Broker-only access has the limits listed in its section.
- The original controlled checks used stand-ins. See the bounded live follow-up below.

### Opt-in GitLab project qualification (#762)

The provider default remains empty. A new queue attempt may carry a server-issued
`gitlabDeliveryProfile` beside its v2 binding. This is separate from the work
identity and never taken from the queue payload. It requires the connection
configuration `"deliveryProfile": "gitlab-ce-19.6.4-project-v1"`. The operator
opts in only for a private single-project source with a dedicated Developer
project token with API and repository write scopes. The tested goal targets
`main`, uses the `orbit/` prefix and requires only `node-test-v1`.

At capture and again before verification, use the guarded connection to check the
edition, exact version, instance, project id, path, direct role, default branch,
issue and MR availability and automatic issue closing. A missing or changed
observation withholds the profile. A historical attempt without this record
cannot acquire it later. The profile only removes the adapter ceiling. All
worker, approval, receipt, independent read and issue link requirements remain.
