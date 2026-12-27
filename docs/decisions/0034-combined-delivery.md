# 0034 — One review for a commit, its push and its change request

Status: accepted (#672). Builds on [ADR 0019](0019-github-completion.md) (write
receipts), [ADR 0020](0020-shared-delivery-contracts.md) (the same contracts for GitLab)
and [ADR 0031](0031-connection-limits.md) (connections limit what agents do through
them).

## Context

An agent that delivers a change calls three tools: `repo.commit`, `repo.push`, and
`pulls.create` (GitHub) or `merge_requests.create` (GitLab). Where policy asks for
approval, a person decides three times about what is one change: first the staged tree,
then the commit that was made from it, then the same commit between two branches. The
second and third decisions add no new content to read.

## Decision

A fourth capability, `repo.deliver`, on the GitHub and the GitLab connector, with the
same arguments on both: `message`, `branch`, `title`, and optionally `repository`,
`body`, `base` and `draft`. It asks for one decision and then does what the three tools
do, through the same code. Its effect is external side effect.

### The reviewed object is the commit that will be pushed

Before a person is asked, the broker stages the workspace and builds the commit object
with `git commit-tree`, on top of the current `HEAD`, with the run's dispatch time as its
date. No ref moves. The same staged change and message give the same commit, so a
repeated call asks for the same decision.

The proposal (`GitProposal` version 1 for GitHub, `BoundProposal` version 2 for GitLab)
has operation `repo.deliver` and names that commit as `head`, its tree, the destination
branch on the remote, the base branch and the base commit. Its paths are the difference
between the base commit and the new commit: everything the push publishes, including
commits made earlier in the checkout and not yet pushed. The reviewer confirms
`reviewed <commit>`, as for a push.

### What is refused before anyone is asked

- Nothing is staged that differs from `HEAD`.
- The destination branch is the base branch.
- The base branch on the remote is not at the commit the checkout holds for it. The
  diff a reviewer reads would then not be the diff of the change request. The agent is
  told to use the separate tools.

### One approval, three steps, no retry

After approval the broker stages again and rebuilds the commit. If it is not the
reviewed one, the approval is not spent. Otherwise the approval is spent once and the
steps run in order:

1. the commit: `HEAD` moves to the reviewed commit, only if `HEAD` is still its parent;
2. the push of exactly that commit to the destination branch;
3. the pull or merge request from that branch into the base.

Each step is the existing reviewed path of its tool, so each records its own events and
audit entry, and the push and the change request each store their own write receipt
with its confirmation. The first step that fails ends the delivery. Nothing is retried
or resumed and the approval stays spent. The agent is told which steps were done and
finishes with the separate tools, each with its own decision.

### Receipts

A consumed approval covered one write receipt. A consumed `repo.deliver` approval
covers two: one `repo.push` and one change request, each for the reviewed commit and
branches. The unique index on receipts is now per approval and capability
(migration `0141`), so each step is still covered once and a single-operation approval
still covers one write.

### Policy

The combined call never needs less than its parts.

- The agent's binding must hold `repo.deliver` and the commit, push and change request
  capabilities of the same connection. The broker refuses the call otherwise, and the
  control plane refuses the proposal.
- The decision is the strictest of the four: the combined capability and each of the
  three steps, evaluated as when they are called alone. A rule on any step is a rule on
  the delivery. Automatic approval is consulted only when no rule decided.
- Where all four are allowed without a person, the three steps run unreviewed, each
  with its normal receipt.
- Autonomy levels, approval modes and four-eyes are unchanged.

A rejected combined request counts as a refused delivery write, like a rejected push.
As for any refusal, a later approval takes it back: an approved push takes back a
refused combined request, and an approved combined request takes back a refused
commit, push or change request. Where a rule lets the push through without a person,
no approval follows a refused combined request, and the run reads as rejected even if
the agent then delivered step by step. To keep three separate decisions, do not grant
the capability.

### Mixed versions

Both directions fail closed. An older control plane stores the request without its
proposal check, and refuses to spend the approval ("missing Git proposal"), so nothing
is written. A newer control plane refuses a request without a complete proposal, and
an older worker does not offer the tool. Upgrade the control plane first.

## Consequences

- A delivery that asked three times asks once where the base did not move. In a
  repository whose base branch moves often, the agent falls back to the three tools.
- The review shows no check result for its commit, as for a commit request: required
  checks run on the commit after the run made it.
- A failure after the push leaves a pushed branch without a change request. This is
  the same state a failed third call left before, and it is reported the same way.
- An approval that was spent before the commit step failed has no receipt. On GitLab
  the run then reports a write without a record and waits for a person, although
  nothing left the worker. This is the same conservative answer as for a spent push
  approval whose write was never reserved.
- Other agents get the capability only when someone ticks it. The **Issue to pull request**
  starting point of guided setup grants it when the chosen connection allows it (added on
  26 December 2026, after this record was accepted).

**Changed on 26 December 2026.** After a push or a change request whose answer did not
arrive, the run makes no further one; a person checks the code host. "Finishes with the three
tools" holds only after a commit that failed. A base branch that moves while the review waits
stops the delivery and leaves the approval unspent.

## Verification

Contract tests for both proposal versions. Broker tests with real Git and a real push
over HTTP, against a stand-in for each host: one review, three writes and their
receipts on GitHub and on GitLab; on GitLab also each refusal, a late change, a lost
answer and the unreviewed path; on GitHub also a refused push, a missing capability
and a deny rule on one step. Store and API tests on PostgreSQL for the receipt rule,
the capability check, connection limits and the delivery result of a refused,
re-approved and delivered combined request. Neither host was run live.
