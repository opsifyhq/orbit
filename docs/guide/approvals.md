# Approvals

Approvals is the queue where a person decides whether an agent may do something that
changes data or acts outside ORBIT. When the platform requires approval for a call, the
run pauses, the request appears here with the exact call, and nothing happens until
someone approves or rejects it. Approvals are enforced by the platform, never by the
agent's prompt.

Proposed changes to agents and skills are reviewed separately, under **Changes** (see
[Versions and change review](change-review.md)).

## When an approval is created

A call needs approval when the platform decision for it is "require approval". That
happens in these cases:

- The agent's autonomy level is 3 (Prepare) and the call is a write or an external side
  effect (approval mode "Follow the autonomy level").
- The approval mode is "Ask for approval for every write and side effect" (`always`, or
  the older `writes`, which behaves the same), at level 3 or above; see
  [Agents](agents.md#autonomy).
- A [tool policy](tool-policies.md) rule with action `require_approval` matches the call.
  A rule can make a decision stricter, never weaker.

Reads on the connector allowlist do not need approval unless a tool policy rule asks for
it. At levels 1 (Observe) and 2
(Recommend) a write or external side effect is denied outright, with no approval request,
whatever the approval mode. At level 4 (Autonomous) allowlisted writes run without
approval unless a rule or the approval mode asks. Native harness tools such as `bash` and
`edit` follow the same rules.

While a request is open the worker waits on it and the run's timeout clock is paused for
that wait (the run normally remains `running`; `awaiting_approval` is kept for older and
imported runs). A request stays open for up to 15 minutes. A request that nobody answers
expires and counts like a rejection: the action is refused, and the agent cannot ask for
the same action again in that run. A run can only wait a limited total time for approvals;
once that is used up, further calls that need approval are denied and waiting counts
toward the run's timeout. A run can have at most 50 pending requests. When a run ends or is
cancelled, its pending requests are expired in the same transaction and can no longer be
decided (409).

## Decide in the queue

To decide, open **Approvals** in the sidebar. **Waiting for a decision** lists each request
with the agent, the call (for example "Comment on issue #12"), its arguments and when it
expires. The arguments are shown in full up to 64 KiB. A longer call shows only its
start and its end, with an "Arguments truncated" warning that gives the full size; approving
it allows the whole call, so reject it if you need to see the rest. Choose **Approve** or
**Reject**. If a request has expired, the card says "Expired ...; the action was refused"
and both buttons are disabled. The page shows up to 200 waiting requests, newest first;
with more, a notice says so and older ones appear as these are decided. **Recent
decisions** shows the 30 latest decisions, loaded apart from the queue, with the status
(Approved, Rejected or Expired), the agent, the time, the comment if there is one, and a
link to the execution.

You can also decide on the [execution page](executions.md). For GitHub changes
choose **Review change** there to open the corresponding request in Approvals.
The web app records a comment for Git confirmations. For other decisions use
the API to add an optional comment.

## Review a GitHub change

When policy requires approval for `repo.commit`, `repo.push` or `pulls.create`,
the broker binds one decision to a versioned proposal. This does not turn
automatic calls into approval requests. Configure the approval mode and tool
rules before the run if human review is required.

1. Open **Git proposal and review digest**. Check the execution, connection ID,
   full repository, operation, base, destination, full arguments and Git IDs.
   The path list for a commit or push is a summary. For a PR inspect the
   actual remote commits. Never rely on a model summary.
2. Use an authorized checkout containing the exact objects. For a pending
   commit this requires operator access to the execution checkout or its
   read-only copy while the worker waits. For a push use the worker checkout.
   For a PR use a trusted checkout of the remote containing both revisions.
   Run the displayed Git diff with the two full IDs. Inspect binary changes,
   file modes and submodules separately where needed. Disable replacement
   objects with `GIT_NO_REPLACE_OBJECTS=1`. Never execute repository code
   during review. A person without access to the complete change must reject.
3. Confirm the full SHA you inspected. For a commit use the staged tree ID
   from `git write-tree` on a disposable copy. For a push or PR use the
   reviewed commit ID. The API requires `comment` to equal `reviewed <SHA>`.
   This is a reviewer attestation. ORBIT cannot establish that someone actually
   read the diff. The proposal records object IDs and digests without copying
   a patch or credentials into the approval.
4. If the worker reports a stale or consumed grant, reconcile any external
   effects before requesting a fresh review. Never repeat an uncertain write.

Only complete SHA-1 proposals are supported. GitHub approvals with legacy
metadata, truncated arguments, more than 64 KiB of arguments, more than 128
changed paths, unsupported paths or more than 32 KiB of proposal data cannot
be granted. Drain older workers before rollout. Old refusals remain readable
and legacy requests can still be rejected. Reconnecting to an identical
pending action on the same dispatch preserves its original expiry. A changed
proposal supersedes the pending request for that operation. PostgreSQL records
one consumption timestamp. Rejection, expiry, cancellation and another
dispatch prevent use. Changed policy, permissions or connection configuration
require a fresh request and may require a new execution.

The broker commits the reviewed tree with its expected parent and updates the
named ref conditionally. It pushes the full reviewed SHA. Push review requires
a local remote-tracking ref for the configured base (default `main`). A PR
requires permission to read the head and base on the same GitHub repository.
GitHub accepts mutable branch names when creating a PR. The worker checks
both revisions immediately before submission and checks the response.
A server-side race can still create an unexpected PR. A mismatch is an
unconfirmed write and requires remote inspection. No automatic retry or
cleanup is performed by this approval flow.

## Who can decide

To see the queue or decide, you need the `approvals:decide` permission. The built-in Owner
and Admin roles have it; Operator and Viewer do not ([roles](rbac.md)). You also need
**use** access to the agent that raised the request (you own it, you are a lead or member
of its team, or you are an owner or admin); someone who can only view the agent cannot
decide. The queue only lists requests for agents you can see.

Deciding after the request expired fails with 409 "approval expired", and deciding a
request that is already decided fails with 409 as well.

## Require a different approver

By default the person who started a run can approve its requests. Turn on the four-eyes
setting to stop that: with `approvalsRequireDifferentApprover` on, the user who requested
an execution cannot approve or reject the approvals it raises (403 "approvals require a
different approver"). The setting is off by default, and the web app has no control for it
yet. Set it through the API with the `settings:write` permission:

```bash
curl -X PUT "$API/api/v1/settings/approvals" \
  -H "Authorization: Bearer $ORBIT_TOKEN" -H 'content-type: application/json' \
  -d '{"approvalsRequireDifferentApprover": true}'
```

## Auto-approve

A team run started with `autoApprove` (the "Auto-approve writes for this run" checkbox)
requires `approvals:decide` and only switches the approval mode to Auto for agents already
at level 3 or 4; it never raises the level. See [Agent teams](agent-teams.md#auto-approve).

## API

- `GET /api/v1/approvals`: query `status` (`pending`, `approved`, `rejected`, `expired`,
  or `decided` for every status but `pending`, newest decision first), `executionId` and
  `limit` (50 by default, at most 200).
- `POST /api/v1/approvals/{id}/approve` and `.../reject` accept `{"comment": "..."}`. GitHub change approvals require the confirmation above.
- `GET/PUT /api/v1/settings/approvals`: the four-eyes setting.
