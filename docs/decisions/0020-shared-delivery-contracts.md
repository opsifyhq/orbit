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

- `adapter_guarantees(github)` is every adapter guarantee except
  `stable_identity`. `adapter_guarantees(gitlab)` is empty. A guarantee is
  added for GitLab by the change that proves it (#695 to #702), never before
  (rule 6 of AGENTS.md).
- A read-only goal requires `frozen_policy`, `source_pagination`,
  `claim_recovery` and `issue_sync`. A tested change requires all version 1
  guarantees. Version 2 also requires `stable_identity`.
- A worker declares its guarantees per code host:
  `{"version": 1, "codeHosts": {"github": ["check_receipts", "exact_review", "write_receipts"]}}`.
  The wire names say `codeHost`, not `provider`: "provider" already means a
  model provider in the API.
  The declaration is optional on the wire. Absent, of an unknown version, or
  for another code host, it is empty. A name this build does not know is
  dropped; an unknown code host is kept and never looked up. A worker cannot
  declare an adapter guarantee.
- `negotiate` returns the missing guarantees with the party that owes each.
  When only the worker is short, another worker may do and the work waits, as
  work that needs a tool waits for a worker that has it (ADR 0018). When the
  adapter is short the work is refused before dispatch, with the list.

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
- **Old workers.** Once enforcement is on (#703), policy work that needs
  worker guarantees is not handed to a worker that declares none. It waits for
  one that does. This is a behaviour change: today such work is dispatched and
  ends unverified. Work without a policy is dispatched as before. During the
  upgrade window policy work waits until at least one upgraded worker claims
  for the team's target.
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
- #701 and #702 add the remaining guarantees for GitLab with their version 2
  evidence, and `stable_identity` for both providers is declared with them.
- #700 uses `ownership_key`: one owner per issue across connections, label
  changes by name, and the release of a cancelled claim.
- #703 sends the worker declaration, enforces `negotiate` at claim and
  dispatch, and shows the result as provider readiness.
- #704 runs one conformance suite over both adapters, starting from the tests
  above.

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
- Nothing here was run against a live GitHub or GitLab.
