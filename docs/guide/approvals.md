# Approvals

Approvals is the queue where a person decides whether an agent may do something that
changes data or acts outside ORBIT. When the platform requires approval for a call, the
run pauses, the request appears here with the exact call, and nothing happens until
someone approves or rejects it. Approvals are enforced by the platform, never by the
agent's prompt.

Proposed changes to agents and skills are reviewed separately, under **Changes** (see
[Versions and change review](change-review.md)).

## You were sent a link

- The card shows the agent, the task of its run, the exact action and where it happens.
  For a code change it also shows the changed files with their diffs.
- Check that the action and its target are what you expect, and read the whole change.
- Reject when something is not what you expect, or when you cannot see the complete change.
  A decision cannot be undone.
- A request waits 15 minutes, unless this installation sets another time. After that the
  action is refused.
- You need the `approvals:decide` permission (the Owner and Admin roles have it) and **use**
  access to the agent; see [Who can decide](#who-can-decide).

## Try it with the demo

A fresh installation with demo data has an agent called **Demo: Notes Keeper**. It needs
no model key and no account. It runs on the mock harness, which follows a fixed script
instead of calling a model.

1. Start a run of **Demo: Notes Keeper** with any task. The local quick start
   (`./scripts/start-local.py`) starts one for you.
2. The agent reads the demo notes, three on a new worker. Reading is allowed, so it runs
   at once.
3. The agent asks to add one note, "Summary of 3 notes". That is a write, and the agent's
   autonomy level is 3 (Prepare), so the platform holds the call and the run waits.
4. Open **Review**, then **Approvals**. The request shows the call (`notes.create`), the connection
   ("Demo notes"), "Simulated, nothing outside ORBIT changes", and the full text of the
   note.
5. Choose **Approve**: the note is created and the run ends with "The platform allowed
   the write and the note was created." Choose **Reject**: nothing is written and the
   run ends with "A person rejected it, so nothing was written."

The request stays open for 15 minutes. The agent's time limit is 30 minutes, and the
clock is paused while you decide.

What is real and what is not: the approval is real. The worker's tool broker checks the
agent's allowed capabilities and its autonomy level, asks the platform for
the approval and waits for your decision, exactly as it does for GitHub or GitLab. Only
the two ends are stand-ins. The agent's steps are scripted, and the notes are a list the
worker keeps in memory. A note you approved is there for the next run, and it is gone
when the worker restarts. With workers that are started for one run, every run starts
with the three notes.

To see the other outcomes, edit the agent. At autonomy level 2 the write is refused
without a request. At level 4 it runs without one. Without `notes.create` in the allowed
capabilities the agent only reads.

The demo agents and the "Demo notes" connection are marked: their names start with
"Demo". Remove them all at once under **Settings → General → Demo data** (see
[Settings](settings.md#demo-data)).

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
imported runs). A request stays open for 15 minutes unless
whoever runs this installation set another time (`ORBIT_APPROVAL_WAIT_SECONDS`, see
[Deployment](../development/deployment.md)). A request that nobody answers
expires and counts like a rejection: the action is refused, and the agent cannot ask for
the same action again in that run (what to do then is in
[An approval expired](troubleshooting.md#an-approval-expired)). A run can only wait a limited total time for approvals;
once that is used up, further calls that need approval are denied and waiting counts
toward the run's timeout. A run can have at most 50 pending requests. When a run ends or is
cancelled, its pending requests are expired in the same transaction and can no longer be
decided (409).

### Hear about it elsewhere

A [notification](outputs.md) can announce a request the moment it is made: choose **Waits
for approval** under its events. The message names the agent and links to the request. It
cannot be answered there: deciding stays in ORBIT, where the full action is shown and your
role is checked.

## Decide in the queue

To decide, open **Review** in the sidebar; **Approvals** is its first tab. **Review** opens on
**Changes** instead when only changes wait.

**Waiting for a decision** lists each request as a card. The page shows up to 200 waiting
requests, newest first; with more, a notice says so and older ones appear as these are
decided. A card shows:

- the agent and its version, the task it was given and who or what started the run;
- the call (for example "Comment on issue #12") and when it expires;
- where the action happens (the repository, the issue number, the chat or channel), above
  **Full arguments**. A call that names no repository says that the connection's default
  is used;
- for an issue, what changes: the title, the state (`close` or `closed` closes it), the
  labels, the assignees and the start of the description;
- the arguments, in full up to 64 KiB. A longer call shows only its start and its end, with
  an "Arguments truncated" warning that gives the full size. Approving it allows the whole
  call, so reject it if you need to see the rest;
- **Open the run**, which shows the run that asked. A request from a step of an agent team
  also links to its **team run**.

Characters that you cannot see, or that change the direction of the text, are written out
everywhere on the card as `⟨U+202E⟩`; an emoji can carry one (`⟨U+FE0F⟩`).

To decide:

1. Choose **Approve** or **Reject**. Both are at the bottom of the card, after everything
   there is to read.
2. Confirm. The question repeats the action and its target, says that the decision cannot
   be undone, and takes an optional **Note** (for a rejection, a **Reason**) of up to 2000
   characters that is kept with the decision.

A decided card stays in place for a few seconds, marked "Approved" or "Rejected", so the
next card's buttons do not move under the pointer. If a request has expired, the card says
"Expired ...; the action was refused" and both buttons are disabled.

**Recent decisions** shows the 30 latest decisions, loaded apart from the queue, with the
status, the agent, the time, the note if there is one, and a link to the run. Select a
decision's title to see exactly what was decided: the same summary and arguments the card
showed. The statuses mean:

| Status | Meaning |
|---|---|
| **Withdrawn** | The request ended before its deadline, because the run ended or the agent changed what it asked for |
| **Expired** | Nobody answered in time |
| **Approved, the write failed** | The approved action failed and nothing changed |
| **Approved, not confirmed** | No usable answer came back, so the action may have been applied ([what to do](troubleshooting.md#an-action-is-not-confirmed)) |

An approval allows an action; it does not say that it worked. An approved GitHub change
also says whether the agent used the approval.

If someone else decides first, your decision is refused with 409 and the message says what
happened and who did it, for example "approval was already rejected by ana@example.com".
The same facts are in the error's `details` (`status`, `decidedBy`, `decidedAt`).

You can also decide on the [execution page](executions.md). For GitHub changes
choose **Review change** there to open the corresponding request in Approvals.

## Review a GitHub change

When policy requires approval for `repo.commit`, `repo.push`, `pulls.create` or the
combined `repo.deliver`, the broker binds one decision to a versioned proposal: the repository it
resolved, the branches, and the exact Git objects. This does not turn automatic
calls into approval requests. Configure the approval mode and tool rules before
the run if human review is required.

### In the web app

The card shows what you need to decide without a terminal:

- **What approving does.** A commit request creates one commit in the agent's
  checkout from exactly the staged files; nothing leaves the worker. A push
  request pushes exactly one commit. A pull request request opens a pull request
  between two branches. A combined request (`repo.deliver`) does all three with one
  decision; see [One review for commit, push and request](#one-review-for-commit-push-and-request).
- **Target.** The repository the broker resolved (not the one the agent named),
  the source issue when the run came from an issue queue, the branch, the base
  with its commit, and the proposed commit or staged tree, each with its full ID.
- **Required checks**, per check of the run's completion policy: the fixed
  command, the result and how long ago it finished. Only **Passed** means the
  check ran on exactly this commit. **Not for this commit** means it passed on
  an earlier commit, **No result** that the worker reported none. A commit
  request has no result of its own, because the commit does not exist until you
  approve; the push request shows them.
- **Changed files**, each with its line counts and its diff. A rename appears as
  a removed and an added file, and the added file names the removed one when the
  content is identical. A changed file mode is named ("now executable"). Files
  that look generated by their path (lockfiles, bundles, vendored code) start
  folded and are still part of the change. Invisible and text-reordering
  characters, Unicode tag characters too, are written out as `⟨U+202E⟩`, and
  the file says how many it has.

When every changed file is shown in full, tick **I read the whole change** and
choose **Approve**. The web app then sends the confirmation of the reviewed
object for you. This is your attestation: ORBIT cannot establish that you read
the diff.

Some changes cannot be shown in full, and the card says which files and why:

| What you see | Meaning |
| --- | --- |
| A submodule and a file were swapped here | A submodule became a file or the reverse; the file's content is not shown. A changed submodule pointer alone is shown by its two commit IDs. |
| Binary content cannot be shown here | An added or changed file is not text. Removing a binary file needs no content and counts as shown. |
| This file is too large to show here | A file over 1 MiB, or a diff of one file over 96 KiB. |
| The change as a whole is too large | More than 640 KiB of diff in total, or more than 300 files in a pull request. |
| A credential ORBIT holds appeared in this file | The text of a credential leased to this run was replaced, so the view differs from what would be written. Treat this as a finding. |
| No diff from the worker | The worker runs an older version, the upload failed, or (for a pull request) the two commits are not in its checkout. |

In those cases the tick box is replaced by the checkout procedure below. A
request that can no longer be approved, because the run, its policy, the
connection or the target changed after the agent asked, says so in red; reject
it and let the agent ask again. If the agent changes the proposal while you
read, the request is withdrawn and a new one appears; approving the old one is
refused.

The diff comes from the worker that holds the objects and is compared with the
proposal before it is stored: same proposal digest, same base and reviewed
object, and for a commit or push the same list of paths. The worker reads file
content itself and ignores `.gitattributes`, so a file marked `binary`, `-diff`
or `linguist-generated` in the repository is still shown as text. The diff can
contain repository content. It is stored apart from the approval, is deleted
with the execution, is shown only to people who may decide the request, and is
never copied into events, the audit log or the approvals list.

### One review for commit, push and request

An agent that also holds `repo.deliver` can ask once for the three steps of a delivery.
The card then says that approving creates the commit, pushes it and opens the pull or
merge request, and it lists the commit message, the branch, the request's title and
description, and the base. You review the commit that will be pushed: the diff is
everything the push publishes, against the base branch.

- The agent needs `repo.deliver` together with `repo.commit`, `repo.push` and
  `pulls.create` or `merge_requests.create` on the same connection. Policy is the
  strictest of the four: a rule that denies or asks for one step applies to the whole
  request.
- It is refused before you are asked when there is nothing to commit, when the branch
  is the base branch, or when the base branch moved on the host since the checkout.
  The agent then uses the three separate tools.
- Your approval is used once. If a step fails, the steps before it stay done, nothing
  is retried, and the agent finishes with the separate tools, each with its own
  request. The run's record shows each step with its own entry.
- Required checks show no result on this card, as on a commit request: the commit
  does not exist in the checkout until you approve. Approving also pushes it, so reject
  the request if you need a check result first.
- Rejecting it counts as refusing the delivery, like rejecting a push, unless you
  approve the push or a new combined request later in the same run. To keep three
  separate decisions, do not give the agent `repo.deliver`.

This works the same on GitHub and GitLab ([ADR 0034](../decisions/0034-combined-delivery.md)).
It was checked with real Git against stand-ins for both hosts, not against a live
GitHub or GitLab.

### GitLab changes

`repo.commit`, `repo.push` and `merge_requests.create` on a GitLab connection
are reviewed the same way. The card names the project by its path, its numeric
id and the instance the connection points at, so a project that was moved or
recreated under the same path is not mistaken for the reviewed one. A merge
request request shows the source and target branch and the diff between them.

- Approving a merge request opens it. It does not merge it, approve it on
  GitLab or start a pipeline.
- If the source or target branch moves after the agent asked, the approval is
  not used and the agent has to ask again.
- If GitLab's answer after the write does not match what you reviewed, or
  never arrives, the agent is told the write is unconfirmed and nothing is
  retried. The write stays on record without a result, and the run cannot
  push or open a merge request again. Check the project before running the
  work again.
- Workers older than this feature cannot ask for these approvals: the request
  is refused and the tool call fails. Upgrade the workers. A request recorded
  before the upgrade can only be rejected.
- For a self-managed instance the Git remote is `cloneBaseUrl`, or the host of
  `baseUrl` when it is not set.

This was checked against a GitLab stand-in with real Git repositories. With a
scripted agent it also ran against a live GitLab CE 19.6.4, for one narrow project
setup; see
[the record](../development/provider-conformance.md#live-project-qualification-762-701).

### In a checkout

Use this when the web app cannot show the whole change.

1. Open **Git proposal and review digest**. Check the execution, connection ID,
   full repository, operation, base, destination, full arguments and Git IDs.
   For a PR inspect the actual remote commits. Never rely on a model summary.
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
   This is a reviewer attestation. The proposal records object IDs and digests
   without copying a patch or credentials into the approval.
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
a local remote-tracking ref for the branch the checkout was cloned from: a team
repository's own `branch`, the run's branch when the run has no repository list,
else the remote's default branch as the clone recorded it (`origin/HEAD`), else
`main`. A PR without a `base` targets that branch. A PR requires permission to
read the head and base on the same GitHub repository.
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
decide. The queue only lists requests for agents you can see. **Approve** and **Reject** show
only on requests you may decide; the others say who can.

Deciding after the request expired fails with 409 "approval expired", and deciding a
request that is already decided fails with 409 as well.

## Require a different approver

By default the person who started a run can approve its requests. Turn on the four-eyes
setting to stop that: with `approvalsRequireDifferentApprover` on, the user who requested
an execution cannot approve or reject the approvals it raises (403 "approvals require a
different approver"). The setting is off by default, and the web app has no control for it
yet. Set it through the API as an Owner, or with a role that has every permission
(`settings:write` alone gets 403):

```bash
curl -X PUT "$API/api/v1/settings/approvals" \
  -H "Authorization: Bearer $ORBIT_TOKEN" -H 'content-type: application/json' \
  -d '{"approvalsRequireDifferentApprover": true}'
```

## Auto-approve

A team run started with `autoApprove` (the "Auto-approve writes for this run" checkbox)
requires `approvals:decide` and only switches the approval mode to Auto for agents already
at level 3 or 4; it never raises the level. At level 3 a write still waits for approval,
so in practice it lifts the Always and Writes modes of level 4 agents. See [Agent teams](agent-teams.md#auto-approve).

## API

- `GET /api/v1/approvals`: query `status` (`pending`, `approved`, `rejected`, `expired`,
  or `decided` for every status but `pending`, newest decision first), `executionId`,
  `limit` (100 by default, 1 to 500) and `cursor` (the previous page's `nextCursor`). The
  response is a page (`items`, `nextCursor`, `total`) over the newest 500 matching
  requests. In each item `canDecide` says whether you may approve or reject it, and
  `needsOtherApprover` that you may not because you started the run
  ([four-eyes](#require-a-different-approver)).
- `POST /api/v1/approvals/{id}/approve` and `.../reject` accept `{"comment": "...", "note": "..."}`.
  For the approval of a GitHub or GitLab change `comment` must be the confirmation
  `reviewed <SHA>`; `note` (at most 2000 characters) is the reviewer's own text and is
  returned as `reviewNote`.
- `GET /api/v1/approvals/{id}/review`: the review of a proposed GitHub or GitLab change
  (target, checks, diff, whether it is still current, what replaced it, when it was used).
  It needs the same access as deciding and returns 404 for other kinds of request. `?evidence=false`
  leaves the diff out; it never changes for a request.
- `GET/PUT /api/v1/settings/approvals`: the four-eyes setting.
