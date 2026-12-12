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
    "requiredChecks": ["unit", "integration"]
  }
}
```

V1 supports a single source and target repository on one connection. Branches
use conservative ASCII Git names. The head must be a child of the specified
namespace, disjoint from the base. Check IDs name operator-controlled checks,
never shell snippets. Freeze their resolved definitions before execution (#655).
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
