# 0019 — Freeze the expected result of GitHub queue work

Status: accepted and implemented (#654, #658). For a run with a policy, the
[delivery result](#delivery-result-658) decides labels and retries. A run without one
keeps the outcome logic. This field grants no permissions and provides no
read-only sandbox. Continue enforcing autonomy and connector permissions.

## Decision

A team manager can declare `workSource.completionPolicy` on a GitHub source.
Use `{"version":"v1","goal":{"kind":"read_only"}}` for a recorded answer,
or declare an issue-to-PR change like this.

```json
{
  "version": "v1",
  "goal": {
    "kind": "tested_pull_request",
    "baseBranch": "main",
    "headPrefix": "orbit/",
    "requiredChecks": ["node-test-v1"]
  }
}
```

V1 supports a single source and target repository on one connection. Branches
use conservative ASCII Git names. The head must be a child of the specified
namespace, disjoint from the base. Check IDs name operator-controlled checks,
never shell snippets. Versioned IDs freeze the command before execution (#655).
An unknown check cannot pass. No prompt, workflow signal (#610), payload,
worker summary or reported check list may select, relax or satisfy a requirement.
Workflow signals may request evaluation or route a step. They carry no proof.

At queue start the API saves `team_runs.input.completionSnapshot` with the
connection ID, repository, positive issue number from the claimed external key
and validated policy. The run ID scopes all evidence. Ignore nested payload
overrides. Reject conflicting identities. Team edits affect future queue starts
(including new queue attempts). Replay reads the original snapshot. A direct
rerun copies it, rechecks access and needs fresh evidence for its own run.
Never substitute a live team definition. An invalid version or corrupt snapshot
blocks verification. Absent snapshots mean unknown intent. Preserve legacy
behavior without claiming verified delivery. Generic, GitLab, disabled sources
and direct non-queue starts have no snapshot. A GitLab source with a policy
gets a version 2 binding instead; see
[GitLab policy runs](#gitlab-policy-runs-695).

## Decision table

This table states the rule. The table under "Delivery result (#658)" below is
the implemented one, with the pending result, automatic retry and next action.

Record execution independently, including failure and cancellation. The first
matching delivery row wins. A shortfall is partial when a write was observed
and incomplete otherwise. Retain all observed effects even after cancellation.

| Evidence for this attempt | Delivery |
| --- | --- |
| Uncertain external write, even on cancellation | Uncertain |
| Cancelled | Cancelled |
| Required action rejected or execution rejected | Rejected |
| Execution still active | Pending |
| Execution failed or timed out | Shortfall |
| Read-only, durable final answer and no task writes | Completed |
| Read-only, missing result or task write observed | Shortfall |
| Missing approved revision | Shortfall |
| Required check failed on the approved revision | Validation failed |
| Missing, skipped, stale or unproven required check | Shortfall |
| No PR and no write | Incomplete |
| Only a branch pushed | Partial |
| PR lacks issue link, mismatched repository, branch, base or SHA | Partial |
| All required checks passed, matching push and verified PR | Completed |
| Optional refusal | Ignore it and apply the other rows, including completed when proven |

For read-only results the control plane must confirm a stored answer and complete
write accounting. Dispatcher bookkeeping is separate. For changes, use the
effective check receipts (#655), immutable authorized proposal (#656), confirmed
push and one independently verified PR (#657). Bind check, approval, push and
same-repository PR head to the same full commit SHA. A tested tree needs proven
equivalence. Require the exact issue link and expected change. Neither a URL
nor a model's assertion is sufficient. Unreadable write state needs reconciliation.

Track issue synchronization separately. Only completed delivery should allow
a done label or completion comment under #658. A synchronization error retries
only synchronization. Never automatically repeat uncertain, rejected or cancelled
work. Reconcile remote state or request an explicit operator decision first.

## Worker check receipts (#655)

Set `workSource.checkBaseline` to true to also test the initial checkout before
the harness runs. The API resolves required IDs from the frozen GitHub team run
using the execution's database relationship. Only the claiming worker can post
typed receipts. Agent text, arbitrary shell results and ordinary events have
no effect on that ledger.

| Operator ID | Fixed process arguments |
| --- | --- |
| `node-test-v1` | `node --test` |
| `python-unittest-v1` | `python3 -I -m unittest discover` |
| `cargo-test-v1` | `cargo test --locked --offline` |

IDs are immutable. Use a new version for an argv change. Use a worker image
with the selected runtime and necessary offline dependencies available without
user credentials. No dependency installation, shell expansion, profile secrets
or harness files from the active workspace are injected. Repository tests run
code. Use the same isolated execution container and resource limits as the
agent for untrusted work. A separate temporary directory alone provides no
security boundary. The native command policy can deny or require approval.
A brokerless execution skips checks.

The worker exports a clean committed tree to a temporary directory, tests it
and rechecks HEAD, index and tracked or new candidate files. Uncommitted work
is stale. V1 accepts no pre-commit proof, even for an identical later tree.
Only final receipts for the same dispatch, repository, check, commit and tree
can satisfy delivery. A missing receipt is missing evidence. A baseline never
counts. Zero exit passes even with no output. Nonzero fails. A signal, timeout,
cancellation, stale workspace, skipped check and missing executable or unknown ID
are separate non-passing results. A runner that itself lies about success or
discovers no tests cannot establish test quality. Choose the runner accordingly.

The receipt reference is the execution ID, dispatch timestamp, phase and check
ID in PostgreSQL. Output is discarded, with no public log, paths or stdout
reference. Duplicate posts replay only an identical receipt. A retry or new
dispatch keeps separate history. To reproduce using Git, Python 3 and a
disposable PostgreSQL database configured via `ORBIT_TEST_DATABASE_URL`, run

```sh
cargo test --locked -p orbit-worker checks::tests
cargo test --locked -p orbit-api --test api_integration github_check_receipts
cargo test --locked -p orbit-store --test store_integration check_history
```

## Remote verification (#657)

A confirmed `pulls.create` URL shows that a write happened. It does not show
that the pull request carries the reviewed change for this issue. For a run
whose snapshot asks for a tested pull request, the control plane compares the
broker's receipts with GitHub and stores the result. The verification itself
changes nothing. It is one input of the delivery result below (#658), which
decides labels, comments and retries.

### Receipts

The broker records each GitHub push and pull request creation in two halves
through `POST /api/v1/worker/executions/{id}/github-writes`. The API stores
them in `github_write_receipts`, bound to the claiming worker token and the
current dispatch, the way check receipts are (#655).

| Half | Stored | Carries |
| --- | --- | --- |
| Intent | Before any network I/O. A refusal stops the write | Write id, capability, dispatch time, connection, actual `owner/name`, branch, base for a pull request, the full commit, and the approval id with its proposal digest where a decision was required |
| Confirmation | After GitHub answered | The pushed commit, or the pull request's number, database id, base and head commit as GitHub returned them |

A confirmation counts only for the intent it answers: same write id,
capability, repository, branch and commit. An intent that names an approval is
accepted only when that approval was consumed for exactly this proposal, and
one approval covers one write. A push sends one named commit, never a ref that
can move while git runs. Receipts hold no credentials, patches, paths or agent
text. The earlier `tool_call` events are still written and still drive the
existing outcome logic.

Upgrade the API before the workers. A worker that cannot store the intent
refuses the write. A pull request the receipt cannot describe (a head in a
fork) proceeds as before and cannot be verified.

### Reading GitHub

One check sends one read-only GraphQL query with the snapshot's connection,
under the team owner's access and the API's outbound policy. It lists every
pull request for the head branch, open, closed and merged, with the issues
GitHub itself reports as closed by each one (`closingIssuesReferences`). The
pull request body, the agent's summary and any URL in the output are never
read. A check never pushes, creates, closes, merges or force-pushes.

GitHub registers a closing reference only for a pull request against the
default branch. A policy whose base is another branch therefore cannot reach
`verified` in v1.

### Results

The first matching row wins. "Since the attempt" means created at or after the
team run.

| Observation | Result |
| --- | --- |
| No snapshot, a read-only goal, GitLab or a direct start | Not verified. No result is stored |
| Corrupt snapshot, or writes recorded only as events by an older worker | `unsupported`, no read |
| No `pulls.create` receipt in the snapshot's repository | `missing`, no read |
| Receipts name more than one head and base pair | `ambiguous`, no read |
| Timeout, 401, 403, 429, 5xx, a refused query or an invisible repository | `unreadable` |
| The host has no GraphQL endpoint or no closing references | `unsupported` |
| More than 50 pull requests for the branch, or the repository was renamed | `ambiguous` |
| More than one confirmed pull request in this attempt | `ambiguous` |
| The confirmed pull request is not listed | `missing` |
| No confirmation, and no pull request since the attempt matches the intent | `missing` |
| No confirmation, and more than one matches | `ambiguous` |
| Another pull request for the branch was created since the attempt | `ambiguous` |
| Head outside the policy namespace, or created against another base | `mismatched` |
| Base changed after creation | `stale` |
| No push receipt for the branch, or created at another commit than pushed | `mismatched` |
| Head no longer the pushed commit | `stale` |
| Closed without a merge | `stale` |
| GitHub does not list the source issue as closed by it | `mismatched` |
| Otherwise | `verified` |

Pull requests from a fork, for another branch or created before the attempt are
existing history. They are counted in the stored observation and never
credited. A pull request this attempt did not create is never credited, even
when it would match. A lost response is recovered only when exactly one pull
request since the attempt matches the recorded intent. A repository the token
cannot see looks like one that does not exist, so it is `unreadable`, never
`missing`.

### Storage and retries

`github_delivery_verifications` keeps the latest result per team run: status,
reason, time of the read, the receipts and the identities GitHub returned.
`GET /api/v1/team-runs/{id}/delivery` returns it.

The first check runs when the run ends. An `unreadable` result is read again
after 1, 5, 30 and 120 minutes, then left for an operator. Every other result
is final until someone asks: `POST /api/v1/team-runs/{id}/delivery/verify`
reads GitHub once more and replaces the stored result. It needs permission to
run the team. Neither path starts an execution, repeats a write or changes the
queue item. All inputs are in PostgreSQL, so a check gives the same answer
after an API restart.

### Limits of v1

- **The first readable result stands.** Only `unreadable` is read again
  automatically, and the first read follows the run's end by seconds. If GitHub
  has not yet registered the closing reference, the result is `mismatched`
  until someone asks for a new check. The delivery result reads once more
  before it counts a fresh mismatch (see below).
- **A failed last push looks like a lost one.** The last push receipt of the
  branch names the expected commit even when it has no confirmation. If that
  push was rejected and the pull request shows the commit before it, the result
  is `stale`.
- **Every GitHub push and pull request creation now needs the receipt
  endpoint**, also without an approval and outside team runs. A worker newer
  than its API refuses these writes.
- **Verified against a stand-in.** The query and the parsing were checked once
  against GitHub's real answer for a merged pull request of this repository. No
  live run has gone through the worker and the verification together.

## Review evidence in the web app (#659)

#656 kept patches out of the approval on purpose and sent reviewers to a
checkout. In #642 that made an informed decision depend on Docker and Git
access. The objects of a commit or push exist only in the worker's checkout
until they are pushed, so the control plane cannot produce the diff itself and
must not run Git.

Decision: the worker builds a bounded diff from the two objects the proposal
names and uploads it before it asks for approval. The record is separate from
the approval and keyed by execution and proposal digest. `GitProposal` v1, the
approval's `requested_action` and the confirmation `reviewed <object ID>` are
unchanged, so the binding of #656 holds whether or not evidence exists.

- The evidence is a view for people. Nothing downstream trusts it. The API
  accepts it only from the worker holding the dispatch, only once per digest,
  and only when its digest, base, reviewed object and (for a commit or push)
  path list equal the proposal's.
- The worker classifies content from bytes and file modes, not from
  `.gitattributes`, and computes the diff itself. Limits: 1 MiB per blob,
  96 KiB of patch per file, 640 KiB in total, 300 files, 1 MiB serialised.
  What is left out is listed with a reason; nothing is dropped silently.
- A credential leased to the run that appears in a patch is replaced, and the
  file then counts as not shown in full.
- The web app sends the confirmation only after every changed file was shown in
  full for exactly that digest. Otherwise the reviewer confirms the object ID
  from a checkout, as before. It remains an attestation.
- A missing upload (older worker, failed request, pull request commits absent
  from the checkout) leaves the approval usable through a checkout.

Consequence: repository content is now stored in PostgreSQL in
`approval_review_evidence` until the execution is deleted. It is served only by
`GET /api/v1/approvals/{id}/review` to people who may decide the request, and
is excluded from events, audit entries, logs and the approvals list.

Known limits: a pull request whose commits are not in the worker's checkout has
no diff here (`scripts/review/browser.cjs` covers one whose commits are, since
#697). Rename detection is limited to identical content. A commit
request cannot show check results for its own commit.

## Delivery result (#658)

One function, `GithubCompletionPolicy::evaluate` in `orbit-domain`, decides the
delivery result. Team finalization and the outcome reconciler both call it
through `delivery_result::decide`, and nothing else decides a policy run. A
run without a snapshot keeps the earlier rules and gets no result.

### Inputs

Every input is a control-plane record of this run. Agent output, events and
URLs in a summary are never read.

| Fact | Source |
| --- | --- |
| How the run ended | `team_runs.status`, and a `rejected` execution |
| Final answer | `team_runs.output` is stored |
| Writes | `github_write_receipts`: any intent without a confirmation is uncertain. Events of a worker older than receipts count too |
| Write accounting | No unconfirmed intent and no execution that lost its worker |
| Authorized commit | The last push receipt of this repository and connection: its branch, the commit it named and the commit GitHub confirmed |
| Checks | The newest final receipt per required check on that commit (#655). `passed` and `failed` count. Skipped, stale, timed out and the like prove nothing |
| Pull request | Only a `verified` remote verification (#657) yields one |
| Refusals | Rejected approvals of the run. A refusal no longer stands once the same action was approved later. A superseded request is `expired` and never a refusal |

A standing refusal of `repo.commit`, `repo.push` or `pulls.create` is required
for a tested pull request. Any other refusal is optional: the other rows apply
and a proven delivery still completes.

### Result, retry and next action

The first matching row wins. "Shortfall" is partial when a write was observed
and incomplete otherwise.

| Evidence | Result | Automatic retry | Next action |
| --- | --- | --- | --- |
| A write without a confirmed result, even on cancellation | `uncertain` | Never | `reconcile_writes` |
| Cancelled | `cancelled` | Never | `requeue`, or `inspect_remote` after a write |
| Required action rejected | `rejected` | Never | `review_rejection`, or `inspect_remote` after a write |
| Run failed or timed out | Shortfall | Only `incomplete` | See below |
| Read-only: answer stored, no write, writes accounted for | `completed` | | `none` |
| Read-only: no answer, or a write | Shortfall | Only `incomplete` | See below |
| No authorized commit pushed | Shortfall | Only `incomplete` | See below |
| A required check failed on that commit | `validation_failed` | Never | `review_checks` |
| No verified pull request, and another read of GitHub is scheduled | `pending` | | `wait` |
| No verified pull request | Shortfall | Never after a push | `inspect_remote` |
| A required check without a passing result, an unaccounted write, or a pull request that differs in branch, commit, repository, issue link, base or prefix | Shortfall | Never | `inspect_remote` |
| Everything proven | `completed` | | `none` |

`incomplete` is retried only when no write was attempted at all, no refusal
stands, no execution lost its worker and attempts remain. Its next action is
`requeue` when it is not retried. `partial` asks for `inspect_remote`. No
result offers `requeue` once a write reached GitHub. The next action is data
for the operator; nothing acts on it. Guided handling is #663.

An intent without a confirmation is a write whose answer was lost or that
failed outright; the broker records nothing for a failed write. It stops being
uncertain when the control plane has the answer from elsewhere: the remote
verification shows this attempt's pull request, the verified head is the
commit the push named, or a later push to the same branch was confirmed.
A creation is only answered by this task's own pull request: same connection,
repository and head branch. Anything else stays `uncertain`, or `pending`
while a read of GitHub that could settle it is still due. When receipts exist,
the older write events are not consulted: they cannot tell a failed write from
a lost answer.

### Pending

Two situations keep the result `pending` and the queue item open, with no
label, comment or retry:

- The verification is `unreadable` and another read is scheduled. When the
  bounded retries run out, the row for no verified pull request applies.
- The verification is `mismatched` within two minutes of the run's end. GitHub
  lists closing references a moment after it creates a pull request, so the
  reconciler reads again, at most once every 15 seconds, before the mismatch
  counts.

### Storage and effects

`team_runs.delivery` holds the result, reason, next action, retry decision,
one entry per requirement with the identities compared, and the evidence
summary. `team_runs.status` keeps how the run itself ended: a run can be
`succeeded` with a `partial` delivery. The queue item gets `delivery` and
`next_action`. Migration `0093_delivery_result.sql` adds the three columns, the lease column and an
index for pending results.
Existing rows keep `NULL`.

Applying a run's outcome takes a short lease on the run
(`team_runs.outcome_claimed_at`, 60 seconds, no connection held), so the
finalizer and the reconciler, or two replicas, never read GitHub or comment
twice for the same run. A second caller waits up to 20 seconds, then leaves
the run to the reconciler. The result is stored before the work source is
contacted. A final result is written once. Replay after a restart, a second replica and the operator's
`delivery/verify` read never change it, so labels cannot flip after the fact.

| Result | Queue item | Issue |
| --- | --- | --- |
| `completed` | `succeeded` | Done label and one comment naming the verified pull request by number |
| `incomplete` with retry | `pending`, one more attempt | Claim label removed |
| `cancelled` | `cancelled` | Failed label |
| Anything else | `failed`, with the reason as its error | Failed label |

The completion comment no longer lists links from agent output for a policy
run. The Issue column is brought about by the recorded operations of the next
section, after the queue item has closed.

### Limits

- A push that Git refused and that nothing later settles reads as `uncertain`,
  like a push whose answer was lost.
- A pending result of a run without an open queue item, such as a direct
  rerun, is decided again by the reconciler but changes no label.
- A read-only run that wrote through a shell outside the broker leaves no
  receipt. The result relies on the broker being the only write path.
- An open item waits up to the verification's retry schedule, a little under
  three hours, when GitHub cannot be read.
- Checked through PostgreSQL and HTTP against a GitHub stand-in. No live run.

```sh
cargo test --locked -p orbit-domain completion
cargo test --locked -p orbit-api --test api_integration delivery_result
cargo test --locked -p orbit-store --test store_integration delivery_result
```

## Issue synchronization (#662)

The delivery result says what a run achieved. Whether its GitHub issue shows
that is a separate fact with its own state, retries and repair. Before this,
the comment was posted before the done label, so a failed label update made a
replay post the comment again, and a connector that stayed broken closed the
item after an hour with nothing recorded.

### Operations

When a result is final, ORBIT records what the issue should show in
`team_issue_sync` (migration `0094_team_issue_sync.sql`), one row per run and
operation, and closes the queue item on the decision. The item no longer waits
for GitHub.

| Operation | Recorded | Exists for |
| --- | --- | --- |
| `comment` | The body, ending in a hidden marker `<!-- orbit-completion:<uuid> -->` | `completed` only |
| `labels` | Labels to add and labels to remove, all owned by the work source | Every final result |

Planning twice changes nothing, so the marker and the body are fixed by the
first plan.

### One attempt

Each attempt takes a claim on the row (one caller, five minutes), reads GitHub
and writes only what is missing.

- **Comment.** List the issue's comments since the plan, up to 1,000. A comment
  that contains the marker means an earlier request arrived, whatever happened
  to its answer: the operation is synchronized and GitHub's comment id is
  stored. Otherwise ORBIT records that a write is being sent, then posts.
- **Labels.** Read the issue. Add the missing labels with GitHub's add-labels
  request and remove the present ones one by one. The whole label set is never
  sent, so a label a person adds at any moment stays. A second read confirms
  the result. A label that someone already removed counts as removed.
- **A newer attempt.** A labels operation of a run whose queue item now belongs
  to a later run is closed without writing. For a retried task, the ready
  labels are restored before the item is released.

The marker is random and exists only in PostgreSQL until the comment is
posted, so a comment written beforehand cannot pass for it. The done label is
no longer read as proof that the comment exists.

### States

| State | Meaning |
| --- | --- |
| `pending` | Not written yet, or a retry is scheduled |
| `synchronized` | GitHub's answer or a read shows the expected state |
| `failed` | Retries stopped and nothing of the last attempt was written |
| `needs_review` | Retries stopped while a write was sent and never confirmed |

A refusal (a 4xx answer) changed nothing. No answer or a 5xx leaves the write
unknown. After the first attempt ORBIT retries after 1, 5, 30 and 120
minutes, then stops. A removed connection, lost access to it, a disabled work
source and a repository outside the work source stop at once. The reason is
fixed wording plus an HTTP status. It never contains a response body, a URL
or a token.

`GET /api/v1/team-runs/{id}/issue-sync` returns each operation with its
state, attempts, last and next attempt, reason and comment id. The queue item
carries `syncState`, the state that most needs attention. The run page shows
both, apart from the delivery result.

### Operator retry

`POST /api/v1/team-runs/{id}/issue-sync/retry` needs `executions:create` and
use access to the team. It reopens only operations that are not synchronized,
with a fresh retry budget, attempts them now and is audited as
`team_run.issue_sync_retried`. An unconfirmed write stays marked, so the
attempt still reads first. It starts no execution, records no write receipt,
pushes nothing and creates no pull request. It answers 409 when nothing is
outstanding or an attempt is in progress.

### Limits

- Work sources with a completion policy only, on GitHub and, since #701, on
  GitLab. Teams without a policy keep the earlier single pass on both. See
  "Issue synchronization on both code hosts" below.
- Since #701 a marked comment counts only from an account ORBIT wrote the
  comment as. A copy of the marker is no longer accepted.
- An issue that gained more than 1,000 comments since the plan stops as
  `needs_review` when a comment write is unconfirmed.
- A person who removes the done label after synchronization is not corrected.
- A claim on a task and this run's label operation can still cross when the
  retry's own label write fails and the task is claimed again within the same
  minute. The later run's claim wins from then on.
- Checked through PostgreSQL and HTTP against a GitHub stand-in. No live run.

```sh
cargo test --locked -p orbit-contracts issue_sync
cargo test --locked -p orbit-store --test store_integration issue_sync
cargo test --locked -p orbit-api --test api_integration delivery_result
```

## Recovery after a GitHub write (#663)

A run under a completion policy that wrote to GitHub and did not end with a
completed delivery leaves work a second run could duplicate. Its queue item is
held until an operator resolves that attempt. The rule lives in
`orbit_domain::recovery` and is used by the guards and by the view.

### Hold

Set when the worker records the intent of its first `repo.push` or
`pulls.create`, in the request the broker waits for before it writes. A failure
to set it refuses the write. The result of a run can stay open for minutes, and
an item cancelled in that time must not start again. When the result is
decided the hold gets its final kind, or lifts because the delivery completed.

| Hold | When |
| --- | --- |
| `write_unconfirmed` | From the first write intent, and afterwards while a receipt has no confirmation |
| `write_attempted` | Every recorded write is confirmed and the delivery is not completed |

#702 adds `write_unrecorded` and `operator_closed`, and holds for GitLab runs;
see [Holds and recovery on both code hosts](#holds-and-recovery-on-both-code-hosts-702).

No hold is set for a run without writes, for a completed delivery, or for runs
without a completion policy: those cannot be verified, and they keep the
earlier behaviour. A lost answer that GitHub settles by itself (the pull
request verifies when the result is decided) completes the delivery and holds
nothing.

While held, the conditional updates that claim, retry or requeue the item
carry `recovery_hold IS NULL`, so the dispatcher, **Run**, **Retry**,
**Requeue** and a concurrent request are all refused in the database, and the
handlers answer 409 with the reason. `POST /team-runs/{id}/rerun` refuses a
run that would leave a hold: an item's attempt is restarted from the queue; a
run no item answers for (a rerun of an earlier run) needs its own recorded
absence, which allows exactly one rerun and never carries `autoApprove` over.

### View

`GET /api/v1/agent-teams/{team}/queue/{item}/recovery` (team view access)
returns what ORBIT recorded and what GitHub held at the last read: the
attempt, the last confirmed write, writes without an answer, the commit
pushed, repository, issue, branch, the branch head on GitHub, the pull
requests of the branch (open, closed and merged), the comparison, the issue
synchronization, every attempt of the item with its resolution, and one entry
per action with `allowed` and the reason or effect. Links are built from the
validated repository name and only for github.com; no URL from a run, an agent
or a response is passed on.

`POST …/recovery/refresh` reads GitHub again and stores the comparison. It
writes nothing to GitHub and changes neither the item nor the delivery result.

### Resolutions

`POST …/recovery/resolve` takes `kind` and a `reason` (1 to 500 characters) and
needs `executions:create` and use access to the team. GitHub is read inside
the call with the team's connection as it is now; an unreadable answer, a
removed connection or lost access resolves nothing.

| Kind | Requires on the fresh read | Effect |
| --- | --- | --- |
| `reconciled` | The delivery evaluator of #658 returns `completed` with only the run's own ending set aside (failed, cancelled or worker lost): authorized commit, passing required checks, write accounting, verified pull request, issue link | The item becomes `succeeded`; the issue update is planned again as done with the completion comment |
| `absence` | For every branch the attempt wrote to: no branch, and no open or merged pull request. Pull requests closed without a merge are recorded and do not block | The hold lifts; the item stays `failed` and Retry, Requeue or Run apply again |

A third kind, `closed` (#702), records that a person dealt with the attempt
without a verification by ORBIT. It needs manage access to the team and starts
nothing.

A resolution is one row per attempt in `team_run_resolutions` with the actor,
the reason, the comparison and the outcome, written in one transaction with
the item change. A second resolution of the same attempt, or one racing it,
answers 409. The attempt keeps its delivery result, receipts and verification;
the resolution is recorded beside them. Each is audited as
`team_queue.recovery_resolved` (or `team_run.recovery_resolved` for a run
outside the queue, `POST /team-runs/{id}/recovery/resolve`, absence only).

Resolving starts nothing. A new attempt is a separate, explicit action and
asks for its own approvals.

### Provider boundary

Recovery exists for items that ran under a completion policy, on GitHub and,
since #702, on GitLab. The rule itself (`orbit_domain::recovery`) takes facts
and returns the actions. One fact, `host`, names the code host of the
attempt, and is absent for a run without a policy. Then Refresh, Reconcile,
Confirm nothing exists and Close are not listed, the view has no `provider`,
the calls answer 409, and the start rules are unchanged. An item is never
offered an action of another code host.

The cases, each a test for GitHub here (the GitLab cases are listed with
#702):

| Case | Expected | Test |
| --- | --- | --- |
| Remote actions without a comparable code host, for every status, hold and connection state | Not listed, refused | `remote_actions_exist_only_for_a_comparable_code_host` (domain) |
| Write answer lost, change exists | Held; every start route refused; accept only after the comparison verifies | API test, journey 1 and 2 |
| Write request lost, nothing or only a branch exists | Held; absence refused while the branch or an open or merged change request exists | API test, journey 3 |
| Result undecided, item cancelled | Held from the first write intent | API test |
| Required check without a passing result | Accept refused | API test, journey |
| Remote unreadable, commit moved, access insufficient | Nothing resolved | API test |
| Connection deleted | Nothing accepted or confirmed absent, nothing starts; closing applies (#702) | API test |
| Two operators at once | One 200, one 409 | API and store test |
| Automatic retry of a held item | Item stays failed | Store test |
| Rerun of a resolved attempt | Refused | API test, journey 3 |
| Task that declares no change request but pushed | Absence on the branch alone | API test |

### Limits

- Unsupported on GitHub: a worker that predates write receipts. It records no
  intent, so its runs set no hold and nothing here protects them.
- Unsupported: accepting the pull request of a run whose required check did
  not produce a passing result, including every run whose harness failed.
- A run whose harness failed has no final check result, because the worker
  skips checks then. Its pull request cannot be reconciled; close it, delete
  the branch and resolve as absence.
- An attempt that also wrote to another repository, or to more than five
  branches, cannot be resolved as absence here.
- Absence is what GitHub showed at the read. A branch pushed a moment later by
  something else is not seen.
- The run's snapshot names its connection. When that connection is deleted,
  or the team owner loses access to it, GitHub cannot be read for the attempt
  and the item stays held: nothing can be accepted or confirmed absent. Since
  #702 a person with manage access can close the attempt; the item then stays
  held as closed and starts nothing.
- Checked through PostgreSQL and HTTP against a GitHub stand-in, and with the
  real API, worker and broker in `scripts/review/browser.cjs` (`HOLD=1`). No
  live GitHub run.

```sh
cargo test --locked -p orbit-domain recovery
cargo test --locked -p orbit-store --test store_integration held_queue_items
cargo test --locked -p orbit-api --test api_integration delivery_result
```

## Broker-only access (#703)

A run under a completion policy, on either code host and for either goal, is
taken only by a worker that keeps the code host's credential out of its
harness's reach, and a read-only goal is offered no write by the broker. The
contract, what a worker inspects and declares, the dispatch rule and the
limits are in
[ADR 0020](0020-shared-delivery-contracts.md#broker-only-access-703). For a
GitHub version 1 run nothing in the decision table changes: the rule decides
which worker may claim the run, not how its result is read.

## GitLab policy runs (#695)

A GitLab work source accepts the same `completionPolicy`, validated by the same
rules. Its queue runs carry a version 2 `deliveryBinding`
([ADR 0020](0020-shared-delivery-contracts.md)) and are decided by the same
evaluator. No GitLab run is a verified completion yet.

These decisions were taken on the maintainer's behalf while implementing #695:

- GitHub keeps version 1 snapshots. Only GitLab runs get a binding. Stored
  GitHub rows, their results and their status are read as before.
- One evaluator. `GithubCompletionPolicy::evaluate` delegates to
  `completion::evaluate_goal(host, goal, …)`, which the binding's goal uses
  too. The rules are the same; only the words differ (GitLab, merge request).
- A result is capped by what is guaranteed. `completion::cap` takes the
  guarantees `negotiate` reports missing for the code host. While any is
  missing, a result that would be `completed`, and a finished run that would
  be `incomplete` only for want of evidence, is `unverified`.
  `adapter_guarantees(Gitlab)` is empty, so today that is every finished
  GitLab policy run.
- `unverified` is a new delivery result. It is not produced for a version 1
  run. It is never retried automatically and its next action is
  `inspect_remote`.

### Frozen at start

At queue start the API resolves the item's project with the source's own
connection (`GET /projects/{path}`) and stores, under `deliveryBinding`: the
tenant, the instance origin, the project id and path as GitLab returned them,
the issue IID from the claimed key, the goal, the policy version and hash, the
run id as the attempt, and the connection id. The run id is chosen before the
input is written.

The start is refused, the item is released as failed with the reason, and no
run is created when:

- the source has no connection, or the key names no project and issue;
- the project is outside the source's project or group, or outside the
  connection's allowlist;
- GitLab refuses the lookup (not found, no access), or returns the project
  under another path than the key names;
- the item or its payload names another project;
- the connection's base URL gives no instance origin.

When GitLab does not answer, or fails on its own (a timeout, 429, 5xx), nothing
is known about the project. The start fails with 502 `upstream_unavailable`,
and the item goes back to `pending` with the reason and one attempt used; the
dispatcher or a person starts it again. The last attempt closes it as failed.

An item whose intent cannot be frozen never runs as work without a policy.
What the payload says about `deliveryBinding`, `completionSnapshot` or
`completionPolicy` is not read.

Reading the binding back (`DeliveryBinding::from_run_input`) freezes it again
from the run's own definition snapshot and compares. A binding that was
edited, belongs to another attempt, or sits beside a version 1 snapshot is
invalid: the run is decided as `incomplete` with that reason, never by the
rules for runs without a policy, and its rerun is refused. A rerun copies the
binding with the new run as its attempt: same work and goal, another
`attempt_digest`.

### Result

`delivery_result::decide` classifies every run once
(`RunContract`: none, version 1, version 2, invalid). For a version 2 run the
facts are what PostgreSQL holds: how the run ended, its output, and the
decisions on its approvals.

| Recorded | Result | Next action |
|---|---|---|
| Run succeeded | `unverified` | `inspect_remote` |
| Run failed or was cancelled | `incomplete` or `cancelled`, with the run's error | `inspect_remote` |
| An approved write (`repo.commit`, `repo.push`, `merge_requests.create`) with no record of its outcome | `uncertain` | `reconcile_writes` |
| A standing refusal of such a write, on a tested change | `rejected` | `review_rejection` |
| Binding invalid | `incomplete`, "delivery binding of this run is invalid" | `inspect_remote` |

Every result has a `guarantees` requirement that lists what is not guaranteed
for the code host, and its evidence names the contract version, the code
host, the instance, the project id and path, the issue, the goal, the attempt
digest and each missing guarantee with the party that owes it. `retry` is
always false: nothing proves that the attempt wrote nothing.

The result is stored once and returned from then on, by finalization, the
reconciler and every read. The source is updated through the existing rule
for a decided result: only `completed` gets the done label and comment, so a
GitLab policy run gets the failed label and its item is `failed` with the
reason. The web app shows the process status and the delivery result apart,
in GitLab's words.

### Worker check receipts (#696)

A GitLab policy run with a tested-change goal gets the same fixed checks as a
GitHub run (the IDs, commands and rules of
[Worker check receipts](#worker-check-receipts-655)). What differs is what a
receipt is bound to.

- **Plan.** The plan is read from the frozen binding only
  (`BoundCheckPlan::from_run`): the instance, the project id and path, the
  connection, the required checks of the frozen goal and the attempt digest.
  `baseline` is read from the run's definition snapshot
  (`workSource.checkBaseline`), as for GitHub. Nothing is read from the
  payload or from the team as it is now. The worker gets it as
  `boundCheckPlan` in the execution context; `checkPlan` is null for such a
  run.
- **Receipt.** A `BoundCheckReport` is the version 1 report, unchanged, with
  `version: 2` and the `attemptDigest`. The worker posts it to
  `POST /api/v1/worker/executions/{id}/bound-checks`. The control plane
  computes the digest from the run and compares; the worker cannot choose it.
  The digest covers the tenant, the instance, the project id, the issue, the
  goal, the policy and the attempt, so a receipt cannot be read as another
  project's, another instance's, another issue's or another attempt's, also
  when two projects hold the same commit.
- **Accepted** only from the worker that holds the dispatch, for that
  dispatch, for a required check and a phase the plan runs, with full object
  ids and a result that agrees with its exit code. An identical repeat is
  accepted; another result for the same dispatch, check and phase is a
  conflict. Unknown fields (output, a verdict, a pipeline) are refused. A
  version 1 receipt is refused for a version 2 run and the reverse.
- **Stored** in `execution_checks` with three new nullable columns
  (`attempt_digest`, `repository_id`, `instance`; migration 0096). The
  `report` column keeps its version 1 shape, so approval review and an API
  replica from before the migration read it as before. Version 1 rows keep
  the columns NULL and are not rewritten.
- **Proof.** `BoundCheckPlan::results_on(receipts, commit, tree)` gives, per
  required check, what the newest final receipt of this attempt on exactly
  that commit and tree says, whichever step of the run reported it. This is
  the version 1 rule with the tree compared as well. If that newest receipt
  is stale, skipped, missing, timed out, cancelled or terminated, the check
  has no result; an older pass on the same commit is not used. A baseline,
  another commit and another attempt are not looked at.
  *Note, 2026-12-26: the commit decides. A receipt whose tree differs is not refused for
  that alone, because one commit has one tree.*
- **Result.** The delivery evidence lists the receipts of the attempt under
  `checkReceipts` (`kind: "local_worker_checks"`, `deliveredRevision: null`).
  The key differs from version 1's `checks`, which is a list of counted
  results. The web app does not show the receipts yet; they are in the API
  response of the run. No
  `check:*` requirement is satisfied yet: which commit the run delivered is
  not known until it is read from GitLab (#698). It is never taken from the
  newest receipt, the run's output or a summary. The result of a finished run
  stays `unverified`, and `check_receipts` stays listed as a missing guarantee
  until workers declare it (#703).

Decisions taken on the maintainer's behalf while implementing #696:

- The receipt wraps the version 1 report instead of copying its fields, and
  is stored in the existing table with new columns instead of a new table.
  Both keep one reader for approval review and leave version 1 rows alone.
- The baseline flag is not part of the attempt digest. A baseline result
  never proves anything, so a changed flag cannot promote a run.
- The worker matches its checkout to the plan by project path and connection,
  as for GitHub. The connection determines the instance, and the control
  plane stores the project id from the binding, not from the worker.
- The worker's repository name rule accepts GitLab project paths with more
  than two segments (`group/subgroup/project`). Before this change it refused
  them ("repository must be owner/repo"), so no check could run for a project
  in a subgroup. Checkout of such a project is exercised end to end; a push
  goes through the same rule and is permitted by it, but was not exercised
  here. GitHub names stay `owner/repo`. For both hosts the rule now also
  refuses a segment that is `.` or `..` and a name that starts with `-`,
  which neither host allows as an owner or project path.

#### Worker prerequisites

Checks run on the worker, in a clean export of the committed tree, with an
empty environment apart from `PATH` and a temporary `HOME`. Nothing is
installed and nothing is fetched, so an air-gapped worker needs everything in
its image:

| Needed | For |
| --- | --- |
| `git` on `PATH` | Checkout, export and the stale-tree comparison |
| `node` with the built-in test runner (`node --test`) | `node-test-v1` |
| `python3` | `python-unittest-v1` |
| `cargo`, with every dependency vendored or cached (`--locked --offline`) | `cargo-test-v1` |
| Test dependencies of the repository, available without network or credentials | Any check |
| A harness with the tool broker (`opencode`, `pi`, `claude_code`) | Authorizing the check command under the agent's command policy. A brokerless run (the mock harness) reports `skipped` |
| The agent's GitLab connector binding with `repo.checkout`, and `cloneBaseUrl` set to the instance on a self-managed GitLab | The checkout the checks run in |

A runtime that is not on `PATH` gives the result `missing`. A dependency that
is not installed makes the test process fail, which is the result `failed`.
Neither is `passed`, and neither is retried or worked around.

#### Local checks are not provider CI

These are checks the worker ran on the commit in its checkout. ORBIT does not
read GitLab pipelines, jobs or commit statuses (nor GitHub Actions or check
runs) and does not wait for them. A green pipeline proves nothing to ORBIT, a
red one blocks nothing, and a pipeline that passed on another commit is not
evidence for this one. Protect branches on the code host if merges must wait
for its CI.

```sh
cargo test --locked -p orbit-contracts --test shared_delivery_contract check_receipts
cargo test --locked -p orbit-worker checks::tests
cargo test --locked -p orbit-worker repository_names
cargo test --locked -p orbit-store --test store_integration bound_check
cargo test --locked -p orbit-api --test api_integration check_receipts
cargo test --locked -p orbit-api --test api_integration delivery_result_decides
node scripts/review/gitlab-checks.cjs
```

The worker tests use real temporary Git repositories and the Python runtime
(a failing baseline, the committed fix, a missing dependency, a missing
runtime, an edit after the commit, and the same commit cloned as a second
project). The store and API tests need `ORBIT_TEST_DATABASE_URL`. The last
command needs Docker, Git and Node: it runs the real API, PostgreSQL and
worker against a GitLab stand-in that serves a real repository in a subgroup,
and shows a failing baseline, a fix committed by a scripted harness, the
passing final check on that commit, and a stale edit that yields no result.
The GitHub regression for checks in one step and the push in a later step is
two cases of `delivery_result_decides_labels_comments_history_and_retries`.

### Review of the exact change (#697)

Before #697 a GitLab `repo.commit`, `repo.push` or `merge_requests.create`
that needed approval was approved as a list of arguments: no proposal, no
diff, no confirmation of an object, and nothing that stopped the worker from
writing something other than what the reviewer saw. A self-managed connection
without `cloneBaseUrl` cloned from and pushed to the public host.

Decision: these three operations are reviewed as GitHub's are, through a
version 2 proposal. `GitProposal` v1 and its records are not edited.

- `BoundProposal` (version 2) wraps the fields of `GitProposal` and adds the
  instance, the numeric project id and, for a run held to a delivery binding,
  the attempt digest. Its digest covers all of them. One reader
  (`Proposal::read`) returns the version an approval carries.
- **Fail closed.** A GitLab commit, push or merge request approval without a
  valid version 2 proposal cannot be created by a current API, and one that
  exists (recorded before the upgrade) can be rejected but not approved,
  awaited or spent. A decision taken on the maintainer's behalf: see the
  rollout note below.
- The worker resolves the project named by the checkout or the arguments to
  its id and current path on the instance, checks the connection's allowlist,
  and refuses when the checkout's project is now known under another path, or
  when the run is bound to another project. Arguments that name a project
  must name that one, by path or id. Conflicting spellings of the source
  branch are refused.
- The API compares what it can without calling GitLab: the instance against
  the connection's `baseUrl`, the allowlist, the policy and argument hashes,
  and for a bound run the attempt digest, instance, project id, connection,
  base branch and head prefix of the frozen binding. A run without a binding
  must not claim an attempt.
- Review evidence, the confirmation `reviewed <object ID>`, single use and
  expiry work as in #656 and #659. The approval names the project by path, id
  and instance, and the web app says "merge request", "source branch" and
  "target branch".
- A merge request is created by project id. Before the approval is spent the
  worker reads both branch heads by id again; a moved target or source leaves
  the approval unspent. After creation it reads the merge request and both
  branches: project ids, branches and the head commit must be the reviewed
  ones. If they are not, the tool result says `unconfirmed GitLab merge
  request identity` with the merge request's number, and nothing is retried.
  `diff_refs` is empty right after creation on a real instance, so it is
  compared only when present and the base is taken from the branch read.
- After a reviewed push the worker reads the branch by project id and
  requires the reviewed commit (`unconfirmed GitLab push` otherwise).
- The Git remote is the connection's own instance: `cloneBaseUrl`, else the
  origin of `baseUrl`. The public host is used only when the connection names
  no instance. This also applies to GitHub Enterprise connections.
- Approving a merge request opens it. It grants no merge, no approval of the
  merge request on GitLab and no pipeline; ORBIT calls none of these.

Rollout: upgrade workers before or together with the API. A worker from
before #697 sends GitLab approvals without a proposal; a current API refuses
them with 409, so its commit, push and merge request tools fail when an
approval is required, instead of asking for an unbound one. Calls that policy
allows without approval are unchanged. The mixed-version journey uses the API immediately before #697.
It accepts the approval with no attempt digest. The current worker refuses
the push, the approval remains unspent and the execution fails. No branch
or merge request reaches the fixture. Build that API separately with
`cargo build --locked -p orbit-api-server` at
`5b5a4e31e5960df82374d15d26252d1872372744`, then run the first command
below from the current checkout with its current worker.

```sh
node scripts/review/gitlab-review.cjs "$PRE_697_API"
cargo test --locked -p orbit-contracts proposal
cargo test --locked -p orbit-contracts review
cargo test --locked -p orbit-worker gitlab_
cargo test --locked -p orbit-worker the_git_remote
cargo test --locked -p orbit-store --test store_integration gitlab_and_github
cargo test --locked -p orbit-api --test api_integration gitlab_proposals
pnpm --filter @orbit/web test
node scripts/review/gitlab-review.cjs
node scripts/review/browser.cjs
```

The worker tests use a real bare repository served over smart HTTP by `git
http-backend` and a counting GitLab stand-in: a push that leaves exactly the
reviewed commit on the remote, a binary file that is withheld, a file too
large to show, a push the instance reports at another commit (spent, pushed
once, reported as unconfirmed), conflicting branch arguments, a merge request whose `sha` arrives late, a target that
moves while the request waits, a source that moves during creation, a
rejected and an expired request, HEAD moved while pending, and a project
whose id changed under the same path. `gitlab-review.cjs` runs the real API,
PostgreSQL, worker and web app with a scripted harness: commit, push and
merge request approved in a browser at 1280 and 360 pixels with the actual
diff of the merge request, a refusal, changed HEAD, changed target branch,
two reviewers at once, expiry and an API restart (a worker lost while a
GitLab request waits is not exercised). `browser.cjs` gained a
GitHub pull request between two commits the remote holds, so the reviewer
reads its real diff (the fixture gap left by #688).

Limits of #697:

- Checked against a GitLab stand-in and local Git repositories. No live
  GitLab, connected or self-managed.
- GitLab's branch and commit endpoints return no tree id. The tree of a merge
  request proposal comes from the commit object in the worker's checkout, so
  a merge request for a commit that is not in the checkout cannot be reviewed
  and is refused.
- Git addresses a project by path. The push goes to the path that resolved to
  the reviewed id immediately before; a project moved in between is caught by
  the read after the push, not prevented.
- No write receipt is recorded and nothing is reserved before the write. An
  unconfirmed write is reported to the agent and in the execution's events,
  and is not evidence the evaluator reads. Closed by #698, below.
- A project id given as a JSON number in the arguments (`projectId: 4711`) is
  refused; the id is accepted as a string.
- The worker does not yet declare `exact_review` for GitLab (#703), and a
  GitLab policy run is still capped at `unverified`.

### Write receipts and reading the delivery back (#698)

Before #698 a GitLab push or merge request left no record the control plane
could read: nothing was reserved before the write, an unconfirmed write was
only text in a tool result, and nothing compared the run's claims with the
instance. A write that policy allowed without approval was not created by
project id and was not read back.

Decision: GitLab pushes and merge requests get version 2 write receipts, and
the delivery is compared with the instance by the rules GitHub's is compared
by. Version 1 receipts, results and tables are not edited or reused.

**Receipts.** `BoundWriteIntent`, `BoundWriteConfirmation` and
`ChangeRequestIdentity` (`orbit_contracts::delivery`, version 2) name the
instance, the numeric project id, the path at that moment, the connection,
the branch, the commit, and for a run held to a binding the attempt digest.
The commit is always known: a push names the checkout's `HEAD`, a merge
request the source head the instance reports. The worker sends them to
`POST /api/v1/worker/executions/{id}/bound-writes`; rows live in
`bound_write_receipts`.

- Both routes are recorded: a write a person approved (the intent carries the
  approval and the proposal digest, and must equal the reviewed proposal) and
  a write policy allows without approval. On the second route the worker
  resolves the project to its id as a review would, takes the commit from the
  checkout or the branch heads from the instance, and creates the merge
  request by id for exactly those two commits.
- The intent is stored before any network I/O. The API accepts it only from
  the worker of the current dispatch, for the project, instance, connection
  and attempt of the run's frozen binding (a run without a binding must name
  no attempt), with an approval that was spent for exactly this proposal when
  it names one, and only while no earlier write of the run is without a
  result. A refused intent stops the write: the tool call fails with `Cannot
  reserve GitLab write` and nothing is sent. A target that cannot be named
  fails with `Cannot resolve the GitLab write target`.
- After a push the worker reads the branch by project id. After a merge
  request it reads the merge request and both branches. Only then is the
  confirmation stored, once: project ids on both sides, branch, commit, and
  the merge request's number and global id as the instance gave them. A
  failed call, a lost answer or a mismatch stores no confirmation; the tool
  result says `GitLab write unconfirmed` and nothing is retried. The run
  cannot start another push or merge request after that.
- No `github.write.*` execution event is written for GitLab, and the queue
  item is not held (holds and recovery are #702).

**Reading GitLab.** `crates/orbit-api/src/gitlab_delivery.rs` reads the
instance the run is bound to with `GET` requests only, through the guarded
client and the API's outbound policy, and addresses the project by its numeric
id in every request:

| Request | Used for |
| --- | --- |
| `GET /projects/:id` | The id answers, with the path, `default_branch` and `autoclose_referenced_issues` |
| `GET /projects/:id/repository/branches/:branch` | Head of the attempt's branch |
| `GET /projects/:id/merge_requests?state=all&source_branch=…` | Every merge request of the branch, open, closed, merged or locked |
| `GET /projects/:id/merge_requests/:iid/closes_issues` | The issues GitLab would close on merge, per candidate |
| `GET /version` | Recorded with the result; not used for any decision |

- Pagination is offset based, 100 per page, at most three pages. The next
  page is read from `x-next-page`, because totals are not always sent. More
  pages than are read, or more than five candidates, is `ambiguous`.
- A merge request counts only if `source_project_id` and `target_project_id`
  both equal the bound project id, and its number and global id are the ones
  the receipt names. The same number in another project, a fork's branch of
  the same name and a merge request with another global id are not it.
- `state: locked` (GitLab is merging) and a missing `sha` (the merge request
  is still being prepared) are not answers. The result is `unreadable` and is
  read again.
- **Unreadable is not missing.** 401, 403, 404, 5xx, a timeout, an incomplete
  body, a connection that now points at another instance, a connection
  without a usable credential and an outbound refusal are `unreadable`. ORBIT
  never reads anonymously: an instance that hides merge requests from the
  public would answer with an empty list, which reads as an absence. A project the token cannot see answers 404 like
  one that does not exist, so a 404 for the project says nothing. A branch
  404 means the branch is gone only because the project was read by id just
  before.
- **Issue relation.** `closes_issues` is documented as the issues "that would
  close when a merge request is merged". It counts only when GitLab would act
  on it: the merge request targets the project's `default_branch` and
  `autoclose_referenced_issues` is true. The entry must carry `project_id`
  equal to the bound project and `iid` equal to the issue. Unknown, never
  missing: an entry without them (an external tracker), a second page, either
  project field absent, and the empty list of a merged merge request, which
  the documentation does not define. `related_issues` and text in titles or
  descriptions are not read.
- The comparison is `orbit_domain::delivery::verify_delivery_on`, the rules of
  [Remote verification](#remote-verification-657) with GitLab's words.
  The result is stored in `bound_delivery_verifications` with the same
  statuses and the same bounded re-read of `unreadable` results, served by
  the existing `GET /team-runs/{id}/delivery` and `POST …/delivery/verify`.
  A run has one contract, so it has a row in one of the two tables. A run
  whose delivery binding does not parse is read by neither path:
  `POST …/delivery/verify` answers 409 and nothing is asked of a code host.

**Result.** `decide_bound` now reads these records instead of counting
approvals:

- An intent without a confirmation is an uncertain write, unless the verified
  merge request shows what became of it (a lost answer to a creation, or a
  push whose commit is the verified head).
- An approved push or merge request that was spent, or that predates reviewed
  proposals, and has no receipt is counted as a write nobody recorded. That is
  a worker from before #698, or an approval that was spent on an intent the
  API then refused, so that nothing was sent. The two cannot be told apart
  from the records, and the result is `uncertain`.
- While the instance cannot be read, or a mismatch is younger than the settle
  time of #658, the result is `pending` with next action `wait`: no label and
  no comment is written. The bounded re-reads of an `unreadable` result then
  decide it. When they run out, the run is decided on what is known (a pushed
  branch and no verified merge request is `partial`, `inspect_remote`), and a
  later manual read does not change the stored result.
- The authorized and pushed commit come from the push receipt. A check
  receipt (#696) counts only on the commit the instance confirmed as pushed;
  every receipt is still listed.
- The verified merge request, its branches, head and issue relation fill the
  evaluator's requirements.
- **Still capped.** `adapter_guarantees(Gitlab)` stays empty and no worker
  declares guarantees (#703), so a run whose every requirement is met ends
  `unverified` with next action `inspect_remote`, and is never started again
  on its own. A decision taken on the maintainer's behalf: these paths have
  only been run against a stand-in, and rule 6 does not let a stand-in make
  an adapter "available". The run page shows each requirement as met and
  names the guarantees that are not declared.

Rollout: upgrade the API and the workers together. A worker with #698 needs
`POST …/bound-writes`; against an older API the call fails and its GitLab
pushes and merge requests are refused before anything is sent. A worker from
before #698 against a current API writes without receipts: reviewed writes
are then counted as unrecorded and the result is `uncertain`; writes that
policy allowed without approval leave nothing, and the result says no merge
request was recorded. Neither combination was run; both are read from the
code. Migration `0097_bound_delivery.sql` adds two tables and changes none.

```sh
cargo test --locked -p orbit-domain delivery
cargo test --locked -p orbit-contracts delivery
cargo test --locked -p orbit-worker gitlab_
cargo test --locked -p orbit-store --test store_integration bound_write_receipts
cargo test --locked -p orbit-api --test api_integration gitlab_delivery
cargo test --locked -p orbit-api --test api_integration github_delivery
node scripts/review/gitlab-delivery.cjs
```

The worker tests use a real bare repository over smart HTTP: the full ref
list of the remote before and after a push differs by exactly the recorded
ref at the recorded commit; a refused intent sends nothing; a lost answer to
a creation and an unreadable branch after a push leave an intent without a
confirmation and no second request; a project whose id changed under the
same path is not written to. The API test drives one finished run through
some thirty answers of a stand-in (pages, states, forks, other projects,
retargeting, a moved head, each kind of issue relation, refusals, outages, a
re-pointed connection) and counts the stand-in's requests: every one is a
`GET` by project id. `gitlab-delivery.cjs` runs the real API, PostgreSQL,
worker and web app with a scripted harness: a reviewed and an automatic
delivery, a merge request that names no issue, a lost answer, an API
restart, repeated verification and an outage with the automatic re-read. The
stand-in looks into the database when a write arrives, and finds exactly that
write recorded without a result.

Limits of #698:

- Checked against a GitLab stand-in and local Git repositories. No live
  GitLab, connected or self-managed, and no statement about a minimum GitLab
  version: the endpoints and fields are taken from GitLab's REST
  documentation.
- What `closes_issues` returns after a merge, for a non-default target branch
  and with pagination is not documented. Those cases are treated as unknown
  or not counted, as described above, and were not observed on a real
  instance.
- A merge request merged before the first read can therefore end `ambiguous`
  even though it closed the issue.
- No hold and no recovery for GitLab (#702): Retry and Requeue are not
  refused after a write. An unconfirmed write blocks further writes of the
  same run only.
- Every GitLab push and merge request is recorded this way, also for an
  execution without a completion policy. A write that failed for certain (a
  push Git rejected, a 4xx answer to the creation) leaves an intent without a
  confirmation like a lost answer does: the run cannot push or open a merge
  request again and, under a policy, ends `uncertain`. GitHub writes are
  guarded the same way (`GitHub write outcome unknown`). Telling a definite failure from an unknown one is
  left for #702.
- A write that needed no approval and came from a worker older than #698
  leaves no record.
- Git addresses a project by path. The push goes to the path that resolved to
  the id immediately before, and is confirmed by id afterwards; a project
  moved in between is detected, not prevented.
- A GitHub write by a run that is held to a GitLab binding is still recorded
  as a version 1 receipt and is not part of this comparison.
- A connection without a credential is never verified: the result waits for
  the bounded re-reads and is then decided without a verified merge request.
- The run page says "ORBIT cannot verify this on GitLab yet" above
  requirements that are met. The wording follows the cap and changes with it.

### Issue synchronization on both code hosts (#701)

The operations of #662 were GitHub's. A GitLab policy run updated its issue in
one pass: the note first, then the labels, with nothing recorded, so a failed
label update repeated the note. And the marker of a completion comment was
matched by text alone.

**One flow, two adapters.** `team_issue_sync` rows now carry `provider` and
`instance` (migration `0099_issue_sync_provenance.sql`). The flow in
`crates/orbit-api/src/issue_sync.rs` is the same for both code hosts: read
first, write only what is missing, record how far it got. The rules are in
`orbit_contracts::issue_sync` and `orbit_contracts::source_claim`. Only the
requests differ:

| | GitHub | GitLab |
| --- | --- | --- |
| Account of the credential | `GET /user` | `GET /user` |
| Comments since the plan | `GET …/issues/{n}/comments?since=` | `GET …/issues/{iid}/notes?sort=desc&order_by=created_at&activity_filter=only_comments`, read until the first note older than the plan |
| Post | `POST …/comments` | `POST …/notes` |
| Labels | `POST …/labels`, `DELETE …/labels/{name}` | one `PUT …/issues/{iid}` with `add_labels` and `remove_labels` |

GitLab's notes list has no filter by time, so it is read newest first, 100 a
page, at most 10 pages. System notes (GitLab writes one for a label change)
are not comments and are skipped, also on an instance that does not know
`activity_filter`. ORBIT compares label names without regard to case on both
code hosts when it decides what is left to change: a label that differs only
in case counts as present and is not written again. That is ORBIT's choice,
as for GitHub since #662; GitLab's documentation does not say how it compares
label names on an issue update.

A GitLab policy run now takes this path: its queue item closes on the stored
decision, and the labels follow as their own operation with their own state,
retries and repair. No GitLab result is a verified completion yet, so today
the product plans only the labels operation for GitLab; the note operation
exists and is tested, and starts to be used when a GitLab result can be
`completed`. The completion comment names the verified change request in the
code host's own form (`Pull request #12`, `Merge request !12`) and contains
no text from the run, so none of its lines can be a GitLab quick action.

**Who wrote the comment.** The marker says which run a comment is for. It
does not say who wrote it: once the comment exists, anyone who can read the
issue can copy the marker. So:

1. Before a comment is sent, ORBIT asks the code host which account the
   connection's credential writes as and stores that account's id with the
   mark that a write is being sent (`writer_ids`). Ids accumulate, so a
   comment sent before a credential rotation is still recognised after it.
2. A comment that carries the marker counts only when one of those accounts
   wrote it (`classify_marked`).

| The issue shows | Result |
| --- | --- |
| No marked comment | Nothing of this operation is there: the comment is posted |
| One marked comment by a recorded writer | `synchronized`, with its id |
| The same, next to copies by other authors | `synchronized`; the note says a copy exists |
| Marked comments by other authors only | `needs_review`, `hold: foreign_marker` |
| More than one by a recorded writer | `needs_review`, `hold: duplicate_comment` |
| A marked comment, and a write went out with a credential whose account the code host did not reveal | `needs_review`, `hold: unknown_writer` |
| A marked comment before ORBIT sent anything | `needs_review`, `hold: foreign_marker` |

A held operation is never answered with a second comment, however often it is
retried. The reason says what to do (remove the copy or the extra comment,
then update the issue), and `POST …/issue-sync/retry` reads the issue again.
`hold` is part of `IssueSync`, so the web app shows the reason alone instead
of the wording for a write in doubt.

**Pinned to the code host, the instance and the project.** An operation is
attempted only while the team's work source is of the row's provider and its
connection points at the row's instance (the origin ADR 0020 defines).
Otherwise it stops with a reason and sends nothing: a project of the same
name on another instance is another project. For a run bound to a repository
the instance and the repository's stable id come from the run's binding, read
from the code host when the run started. A GitLab operation of such a run is
addressed by project id (`/projects/{id}/issues/{iid}`), never by a path that
may name another project by the time of a retry. GitHub is addressed by
`owner/repo`, which GitHub keeps answering for after a rename. Rows from
before the migration have no instance; it is recorded with their next write.

**Not taken by another pass.** A new plan and an operator's retry are not due
for the scheduled pass for one minute. The planner attempts them at once
whatever the schedule says, and the scheduled pass of another replica can no
longer take the operation in between (which made the planner report it as
still pending).

**Without a completion policy** nothing changed, on either code host: no
stored decision, one pass when the run ends, no recorded operations, nothing
to repair on its own. Its known limit stays: the comment goes first, so a
pass whose label update fails is repeated with its comment
(`*_runs_without_a_policy_keep_the_single_pass`).

Limits of this part:

- Checked against stand-ins that count every request, with PostgreSQL, the
  real API and the web app. Not against GitHub.com or a GitLab instance.
  PostgreSQL itself was restarted in the GitLab journey only; the API tests
  cover a replaced API process, not a restarted database.
- Unverified assumptions about GitLab, to settle against a real instance
  (#704, #679): that the marker, an HTML comment, comes back unchanged in a
  note's `body`; that `GET /user` answers with an `id` for project and group
  access tokens, whose notes carry that id as `author.id`; and that an
  instance without `activity_filter` ignores the parameter. GitLab's
  documentation states the parameters of the notes list, `author.id` and
  `system` on a note, `add_labels` and `remove_labels`, and a 404 for a
  private project the caller is not a member of. It does not state the rest.
- The product plans no GitLab note today, because no GitLab result is
  `completed`. The note operation was driven in tests by planning it through
  the store, on the same code path a completed result will take.
- An operation is tied to the instance origin as the connection spelled it. A
  connection whose `baseUrl` is changed to another spelling of the same
  instance (an in-cluster service name instead of the ingress host) stops its
  outstanding operations, as it gives new claims another owner key (#700).
  Restore the spelling and retry.
- A GitLab operation of a run without a binding (none today: unbound GitLab
  runs take the single pass) would be addressed by path.
- A credential whose account the code host does not reveal can still write.
  After a lost answer its comment cannot be attributed and is held.
- An operation whose comment write was sent before the upgrade keeps the
  earlier rule for that comment: the marker alone decides.
- Somebody who can write as ORBIT's account can still forge the comment.
- A person who deletes ORBIT's comment after synchronization is not corrected.
- Operator reconciliation after an uncertain GitLab write is #702.
- **Upgrade:** replace all API replicas in one rollout. An older replica stops
  a GitLab operation as "no GitHub work source", which ends it as `failed`
  until an operator retries it on a new replica.

```sh
cargo test --locked -p orbit-contracts issue_sync
cargo test --locked -p orbit-store --test store_integration issue_sync
cargo test --locked -p orbit-api --test api_integration issue_sync_is_reconciled
cargo test --locked -p orbit-api --test api_integration without_a_policy
node scripts/review/gitlab-sync.cjs        # labels, PostgreSQL restart, 1280 and 360
HOLD=1 node scripts/review/browser.cjs     # a copied marker, held and repaired
```

### Holds and recovery on both code hosts (#702)

Recovery (#663) existed for GitHub runs with a completion snapshot only. A
GitLab policy run that pushed a branch or created a merge request and did not
complete could be retried, requeued, run again or picked up by the dispatcher,
and each of those would push another branch and open another merge request.

**One rule, two adapters.** `orbit_domain::recovery` takes the code host as a
fact (`RecoveryFacts.host`) and words every reason with that host's name and
its noun for a change request. GitHub's sentences are what they were
(`github_wording_is_what_it_was`), and no item is told about another code
host (`an_item_is_never_told_about_another_code_host`). In the API,
`recovery::Policy` picks the adapter from what the run froze at its start: a
completion snapshot is GitHub (version 1), a delivery binding is read through
`gitlab_delivery`. Only the reads of the code host are adapter code: the
branch, the change requests of the branch and the comparison. Guards,
resolutions, storage, the view and the audit entry are shared.

**Hold.** A run with a delivery binding holds its queue item from the first
intent recorded on `…/worker/executions/{id}/bound-writes`
(`repo.push`, `merge_requests.create`), in the request the broker waits for
before it writes; a failure to set the hold refuses the write. When the
result is decided the hold gets its final kind:

| Hold | When |
| --- | --- |
| `write_unconfirmed` | A recorded write has no confirmation |
| `write_unrecorded` | Every recorded write is confirmed, and a write to the run's code host was approved and handed out without any record: the worker predates write receipts. Version 2 runs only |
| `write_attempted` | Every write is recorded and confirmed, and the delivery is not completed |
| `operator_closed` | An operator closed the attempt (below) |

A GitLab delivery is never `completed` today: the adapter declares no
guarantee, so the result is capped at `unverified`. Every GitLab policy run
that wrote therefore ends held, and a person decides what follows. That is
the intended state until GitLab delivery is verified against a real instance.

The guards are the ones of #663: the statements that claim, retry or requeue
an item carry `recovery_hold IS NULL`, and the rerun of the run is refused.
Each refusal names the item's own code host.

**Resolutions.** `POST …/recovery/resolve` takes a third kind.

| Kind | GitHub | GitLab | Effect |
| --- | --- | --- | --- |
| `reconciled` | As in #663 | Listed and refused, with the reason: ORBIT cannot verify a delivery on GitLab yet, so no merge request is accepted as the delivery, whatever the instance shows. No done label and no completion note are written | Item `succeeded` (GitHub only) |
| `absence` | As in #663 | The project answers by id, and for every branch the receipts name: no branch, and no open or merged merge request whose source project is this project. Closed merge requests are recorded and do not block | The hold lifts; Retry, Requeue and Run apply again |
| `closed` | New on both | New on both | The hold becomes `operator_closed`. Nothing starts |

Not an answer for `absence` on GitLab, each refused with its reason: a
refusal (403, 404) or an outage of the project, the branch or the merge
request list; a list that is incomplete; more than five branches; a receipt
that names another project; a merge request GitLab is still changing
(`locked`, or open or merged without a commit). A closed merge request is an
answer whatever else it shows, also when the instance no longer lists a
commit for it. A project the credential cannot see answers like one
that does not exist, so a 404 for the project is never an absent branch. An
attempt with an unrecorded write, or with no recorded branch at all, has
nothing ORBIT could confirm as absent, and `absence` is refused for it also
after a closure.

**Closing an attempt.** `closed` records that a person dealt with what the
attempt left: merged the merge request by hand, kept it for review, or looked
at the project after an old worker wrote. It needs manage access to the team
(`reconciled` and `absence` need use access) and a reason. ORBIT reads the
code host when it can and stores what it showed beside the reason
(`outcome.remote`, with `read: false` and why when it could not), together
with `verifiedByOrbit: false` and the write counts. When the attempt's
branches could not all be read, the stored comparison says `unreadable` and
keeps the comparison of the records under `comparison`, so "no merge request
was recorded" never stands as what the code host showed. A run outside the
queue has no closure: nothing starts it again by itself. A closure writes
nothing to the
code host, changes neither the delivery result nor the issue, and does not
make the item `succeeded`.

A closure verified nothing, so it allows nothing: the item keeps a hold
(`operator_closed`), and Run, Retry, Requeue, the rerun and the dispatcher
stay refused. The one thing that may follow is an `absence` the code host
confirms. It replaces the closure in the attempt's one resolution row, keeps
it under `outcome.closed` (actor, reason, time, what was read), lifts the
hold and allows one new start. Replaying the run's outcome does not lift a
closure. This kind was decided here, on the maintainer's behalf: #663 left a
held item whose connection was removed without any operator action, and the
alternative, a closure that reopens the item, would start a second run on a
person's word alone.

**Rows from before.** Migration `0100_recovery_closure.sql` widens the checks
on `recovery_hold`, `resolution` and `team_run_resolutions.kind`, and holds
the items of bound runs that had already ended when it ran: terminal, not
completed, not resolved, and with a write receipt or an approved GitLab write
without one. The store test runs that statement on rows of each kind.

**Mixed versions.**

- API replicas: an older replica refuses a held item, because the guard is in
  the SQL it already runs. It does not set the hold for a bound run, and when
  it applies a run's outcome it can lift a closure. Replace all API replicas
  in one rollout.
- A worker from before write receipts (#698): a write it made after an
  approval is found when the run ends and holds the item as
  `write_unrecorded`; only closing applies. A write of such a worker that
  needed no approval leaves no record at all and holds nothing.
- Refusing a worker that cannot record writes before a run is dispatched to it
  is #703. No worker declares what it guarantees yet.

| Case | Expected | Test |
| --- | --- | --- |
| Merge request created, answer lost | Held from the first intent; Run, Retry, Requeue and Run again refused, in GitLab's words | `gitlab_writes_hold_the_item_until_resolved_or_closed`, journey |
| Automatic start of a held or closed item | The claim the dispatcher uses returns nothing, for pending, failed and cancelled items | Store test |
| Merge request or branch exists | `absence` refused, with what exists | API test, journey |
| Merge requests unreadable (403), project 404 or 503, merge request still changing | Nothing resolved; the view shows the read as failed, not as none | API test, journey |
| Closed merge request, with and without a commit | Counts as closed; absence confirmed | API test (both), journey (without) |
| Merge request of another project on the same branch name | Not counted as the attempt's | API test |
| Accept the merge request | Refused with the reason | API test, domain test, journey |
| Two operators close at once | One 200, one 409, one audit entry | API, store test, journey |
| Closed attempt | Every start refused; outcome replay does not lift it; only `absence` follows | API, store test, journey |
| Absence after a closure, then Retry | One new run with no inherited approval or receipt; the earlier run is not run again | API test, journey |
| Approved write without a receipt | `write_unrecorded`; only closing applies, and no absence after it | API test, domain test |
| Close without manage access | 403, and the action is listed as not allowed | API test |
| Harness failed after six pushes | Held; absence refused ("too many branches"); closing applies | API test |
| Item cancelled while its run was pushing | Held; nothing resolved until the execution has stopped; absence when the push never arrived | API test |
| Connection removed | Nothing is read; `absence` refused; closing applies and records that nothing was read | API test (GitLab and GitHub) |
| API restart | Still held | Journey |
| Items that ended before the migration | Held by the backfill | `a_closure_keeps_the_hold_and_bound_runs_are_held` |

```sh
cargo test --locked -p orbit-domain recovery
cargo test --locked -p orbit-store --test store_integration a_closure_keeps
cargo test --locked -p orbit-api --test api_integration gitlab_writes_hold
node scripts/review/gitlab-recovery.cjs
```

### Limits

- No verified completion on GitLab. Check receipts (#696), exact review
  (#697), write receipts and the comparison with the instance (#698) fill the
  requirements of a result, and the result is still capped at `unverified`:
  the adapter declares no guarantee until these paths have run against a real
  GitLab. Worker declarations and refusal before dispatch are #703.
- Check receipts were exercised against a GitLab stand-in and local Git
  repositories. No live GitLab, connected or self-managed, and no real
  air-gapped worker image.
- A worker from before #696 does not know `boundCheckPlan` and runs no checks
  for a GitLab policy run. Nothing is then proven for that run.
- A GitLab write by a worker from before #698 that needed no approval leaves
  no record the evaluator reads.
- Every GitLab policy run that wrote ends held, because no GitLab delivery
  completes yet. No merge request can be accepted as a delivery; an attempt is
  resolved by a verified absence or closed by a person.
- A closed attempt whose branch or merge request stays on GitLab never starts
  again from its queue item. That is the point of the closure, and it has no
  undo short of a verified absence.
- A GitLab write by a worker from before #698 that needed no approval holds
  nothing.
- A GitHub run (version 1) with an approved write and no receipt is still not
  held: the `write_unrecorded` rule reads version 2 records only.
- The recovery view has no links to GitLab: the address of the API is not
  known to be the address a browser uses.
- A merged or open merge request for which GitLab lists no commit refuses an
  absence as "still updating", not as an existing merge request. Nothing is
  resolved either way; the reason is less exact.
- Recovery on GitLab was checked through PostgreSQL and HTTP against a GitLab
  stand-in, and with the real API, worker, broker and web app in
  `scripts/review/gitlab-recovery.cjs`. No live GitLab, connected or
  self-managed.
- A project that was renamed or moved after its issue was claimed does not
  start: the key names the old path.
- The team form has no fields for a completion policy on either provider.
  It is set over the API.

  Note, 2026-12-26: the form has them, under **Result check** in the work source.
- Checked through PostgreSQL and HTTP against a GitLab stand-in, and with the
  real API, a worker with the mock harness and the web app in
  `scripts/review/gitlab-intent.cjs`. No live GitLab, connected or
  self-managed.

```sh
cargo test --locked -p orbit-domain completion
cargo test --locked -p orbit-contracts --test shared_delivery_contract
cargo test --locked -p orbit-api --test api_integration gitlab_policy
cargo test --locked -p orbit-api --test api_integration stored_github_and_legacy
```

## Amendment (2026-12-19): the outcome lease wait and the single pass

Two statements above no longer describe the code.

- **Delivery result, storage and effects:** "A second caller waits up to 20
  seconds". Only an operator's cancel still waits for the outcome lease. The
  finalizer, preflight and the outcome reconciler try the lease once and leave
  a held run to the reconciler's next pass, so a held lease no longer stops
  the team-run loop. The lease itself is unchanged.
- **Issue synchronization on both code hosts, without a completion policy:**
  "the comment goes first, so a pass whose label update fails is repeated with
  its comment". The pass now takes the claim, failed and ready labels off
  first, then posts the comment, then adds the done label. The posted comment
  is recorded on the run (`team_runs.outcome_comment_posted_at`, migration
  `0128_team_run_outcome_comment.sql`), so a repeated pass writes only the
  labels. A comment whose answer was lost is not recorded and is posted again.
  The comment on GitLab names no links, because nothing on GitLab is verified
  for such a run.

```sh
cargo test --locked -p orbit-api --test api_integration runs_without_a_policy_keep_the_single_pass
cargo test --locked -p orbit-api --test api_integration an_outcome_pass_does_not_wait
```

## Amendment (2026-12-24): one GitLab setup can end `completed`

The statements above that no GitLab run ends `completed` hold for every GitLab setup except
the opt-in project profile of
[ADR 0020](0020-shared-delivery-contracts.md#opt-in-gitlab-project-qualification-762).

## Amendment (2026-12-24): outcomes have a loop of their own

The loop that advances team runs only ends a run now. It sets `team_runs.outcome_due_at`
in the statement that ends the run (migration `0136_team_run_outcome_due.sql`), and a
separate loop applies the outcome: it reads the code host, stores the delivery result,
closes the queue item and updates the issue. "The finalizer" above is that loop. A run
stays due until its outcome is applied and its result is not pending, with or without a
queue item, and every try moves it behind the runs that wait. One code host that does not
answer therefore no longer holds the runs of every other team.
