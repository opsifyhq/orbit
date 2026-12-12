# 0019 — Freeze the expected result of GitHub queue work

Accepted for intent capture (#654). Runtime enforcement, including label and retry
decisions, is pending #658. **Current success and done labels still follow the
existing outcome logic.** This field grants no permissions and provides no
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
and direct non-queue starts have no snapshot.

## Decision table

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
no diff here. Rename detection is limited to identical content. A commit
request cannot show check results for its own commit.
