# Task measures

What ORBIT measures about a delegated task (#670): whether the change was
accepted, how much attention it took, how often it was redone and what it cost.
The decision behind it is [ADR 0021](../decisions/0021-task-measures.md).

- API: `GET /api/v1/task-measures?from=&until=&teamId=` (permission
  `executions:read`), `POST /api/v1/agent-teams/{teamId}/queue/{itemId}/verdict`
  (`approvals:decide`), `GET` and `POST /api/v1/model-prices` (`settings:read`,
  `settings:write`).
- Code: `orbit_domain::measures` computes every number from plain facts;
  `orbit_store::measures` reads the facts; `handlers::measures` serves them.
- Tests: `crates/orbit-domain/tests/task_measures.rs` (the dataset below),
  `task_facts_follow_identity_visibility_and_the_window` in
  `crates/orbit-store/tests/store_integration.rs` and
  `task_measures_prices_and_verdicts_over_the_api` in
  `crates/orbit-api/tests/api_integration/queue_delivery.rs`.

## Three rules

- **Unknown is not zero.** A value nothing observed is `null`. A cost that covers
  only some executions says how many it does not cover, and a ratio built on it
  says it is a lower bound.
- **A window ends at `until`.** A task belongs to the window in which its first
  attempt started: `from <= start < until`. An `until` in the future is the
  present. Every record with a time is read only if that time is before `until`:
  attempt starts and ends, execution starts and ends, decisions, verdicts,
  code-host states and a person's actions. An execution that had not ended by
  `until` counts as an execution with no outcome and no tokens yet. An execution
  that ended without an end time (cancelled before it started) ended when it last
  changed. Two values are
  read as they stand now, because ORBIT keeps no history of them: the delivery
  result of an attempt that ended before `until`, which a reassessment may change
  later, and the agent version's model. Nothing is stored per window, so
  verifications, synchronisation or the dispatcher running again count nothing
  twice.
- **Merged is not accepted.** Acceptance is a person's recorded verdict. A merge
  is what the code host reports. Both are kept; neither stands in for the other.

## The task

A task is an issue of a code host, as one organization works on it. Its key is
the ownership key of #694 and #700:
`{organization}:{github|gitlab}:{instance origin}:{repository id}#{issue}`.

- Every queue item with that key is the same task, whichever team or connection
  reached it. A renamed or transferred repository keeps its id, so its task
  continues. The same project id and issue number on another instance is another
  task.
- An item without the key (queued by hand, or from a code host that gave no
  stable repository id) is its own task, `item:{queue item id}`, and is marked
  `stableKey: false`. The same issue reached another way would count again.
- An **attempt** is a team run started for one of the task's items. Its
  executions are the team run's executions, failed ones included.
- The **change** of a task is its change request, named by the code host's own id
  of it under the instance: `{host}:{instance}:{id}`. Two tasks whose change
  requests are the same (one merge request that closes two issues) share one
  change, and an accepted change is counted once. A task without a stable key
  names no instance, so its change is its own and is never merged with another
  task's.

## Dispositions

Exactly one per task, from the latest verdict and the latest code-host state in
the window:

| Disposition | When |
| --- | --- |
| `accepted_by_human` | The latest verdict is `accepted` |
| `declined` | The latest verdict is `declined`; or no verdict and the change request is closed without a merge |
| `abandoned` | The latest verdict is `abandoned` |
| `merged` | No verdict, and the change request is merged |
| `unresolved` | No verdict, and the change request is open; or an attempt left a change request or reached its goal and nothing else is known |
| `unknown` | Nothing of the above was recorded |

A verdict outranks the code host: a change a reviewer declined stays declined
after it is merged, and `merged: true` says the merge happened anyway. A later
verdict replaces an earlier one; every verdict is kept and the audit log names
who recorded it.

The code host's state comes from the delivery verification (ADR 0019, ADR 0020).
Each time a verification reads the change request in another state than the last
one recorded, the new state is kept with its time (`task_remote_states`). The
change request is the one the verification matched or, when it did not match (a
closed one is `stale`), the one the run's receipts name. A read that lists nothing
or cannot be trusted (`missing`, `unreadable`, a merge request GitLab is still
updating) keeps nothing. A change request closed and opened again is a
**reopening**. The measures read only these records: computing them calls no code
host. To refresh a state, verify the delivery again
(`POST /api/v1/team-runs/{id}/delivery/verify`). That reads the code host with the
connection's own credential and within its bounds. A verification that settles a
result still open lets the usual outcome pass update the issue afterwards, as any
verification does. Keeping the state never stops a verification from being
saved.

## The dictionary

Per task (`tasks[]`) and, summed, per window (`total`) and per code host
instance (`segments[]`). Times are seconds from the task's first start.

| Field | Unit | Source | Unknown, and zero |
| --- | --- | --- | --- |
| `disposition`, `merged` | | Verdicts, code-host states | `unknown` when nothing was recorded |
| `attempts`, `retries` | count | Team runs of the task's items; retries are attempts after the first | |
| `executions`, `failedExecutions` | count | Executions of those runs; failed, timed out, rejected or cancelled | |
| `firstResultSeconds` | s | First attempt end after which the code host showed a change request | `null`: none did |
| `deliverySeconds` | s | First attempt end whose delivery result reached the goal (`completed`, or `unverified` where the code host is capped) | `null`: none did |
| `resolutionSeconds` | s | The verdict or code-host state that set a final disposition | `null` while `unresolved` or `unknown` |
| `waitSeconds` | s | Time during which at least one decision was waiting; one still waiting at `until` counts up to `until` | Waiting is not work |
| `activeHumanSeconds` | s | Not observed: ORBIT does not see how long a person works | Always `null`, never derived from waiting |
| `decisionsRequested` | count | Approvals of the task's executions | A write the autonomy policy allows without approval creates no approval and is not counted |
| `decisionsMade`, `decisionsRejected`, `decisionsPending` | count | Decided by a person; of those, rejected; still waiting at `until` | An expired approval is neither made nor pending |
| `interventions` | count | Attempts after the first that a person started (`startedBy: person` on the run, or a rerun); a person's cancellations, retries, requeues and issue repairs, from the audit log; recovery resolutions | The first start of an item is not one, whoever queued it. Automatic retries and the cancellation of a start that failed are not. With `ORBIT_AUDIT_RETENTION_DAYS`, actions older than the retention are no longer counted |
| `rework` | count | Attempts started after a rejected decision or a declined verdict, plus reopenings | |
| `reopened` | count | Change request back to open after merged or closed | |
| `correctiveEdits` | count | Commits a person added to the change: not read from the code host | Always `null` |
| `inputTokens`, `outputTokens` | tokens | `usage` of each execution | Sums over `executionsWithUsage` only |
| `cost` | money | Tokens times the operator's price, per currency | See below |
| `partial` | | The caller may not see some attempts of the task, or a team filter left them out | Their facts are not returned, only this flag |
| `stableKey` | | The key is an ownership key | |

Window totals add: `tasks`, `byDisposition` (every disposition, zero where
none), `acceptedChanges` and `mergedChanges` (distinct changes), the counts and
seconds above, `medianDecisionsPerAcceptedTask` (`null` without an accepted
task), `partialTasks`, `unstableKeys` and `costPerAcceptedChange`.

## Cost

ORBIT knows no price. An operator states price lists (`POST /api/v1/model-prices`):
a version name, a currency, the moment from which it applies and, per
`provider/model`, a basis and two amounts in millionths of the currency per
million tokens. A stored line is never changed; a new price is a new version, and
an execution uses the line for its model with the latest `effectiveFrom` at or
before the execution was created. Cached input counts at the input price, so with a
provider that charges less for it the real cost is lower.

| Basis | Meaning | In the sums |
| --- | --- | --- |
| `metered` | Charged per token by the provider | `meteredMicros` |
| `estimated` | The operator's estimate, for example of internal compute | `estimatedMicros` |
| `subscription` | Paid for, not per token | Counted in `subscriptionExecutions`; no amount, and not zero |

An execution is **unknown** (`unknownExecutions`) when its agent left the model to
the harness (the platform does not know what ran), when no price line covers its
model at that time, or when it reported no tokens. Agents whose model the harness
manages, the usual setup for OpenCode, Pi and Claude Code with their own accounts,
therefore have no known cost at all: their tokens are counted, and the cost says
it covers none of them. `complete` is true only when
every execution has a metered or estimated price.

`costPerAcceptedChange` divides the cost of every task in the window, failed,
declined and abandoned ones included, by `acceptedChanges`, per currency, rounded
to the nearest millionth. It has no value with `noValue: no_accepted_change` when
nothing was accepted, and `no_known_cost` when nothing could be priced.
`lowerBound` is true when some execution is a subscription or unknown. Currencies
are never converted.

## Visibility, retention and privacy

- The measures show the attempts of teams the caller may see, with the same rules
  as the rest of the API (owner, team, organization visibility and team
  isolation). A task with hidden attempts is marked `partial`; nothing of the
  hidden part is returned, not even its count.
- Archiving (`ORBIT_ARCHIVE_AFTER_DAYS`) marks runs and executions and keeps them,
  so the measures of an old window stay the same. Deleting an agent team, an
  agent or the organization deletes their runs and executions, and the measures
  lose them: there is no separate copy.
- The measures hold no prompt, output, credential or repository content: counts,
  times, token numbers, the ownership key and the change request's id. The
  Prometheus metrics (ADR 0014) gain nothing: a task, repository, model or
  instance is never a label.

## The dataset

`crates/orbit-domain/tests/task_measures.rs` holds seven tasks and the totals
below, worked out by hand. Prices: `anthropic/sonnet` metered at 3.00 and 15.00
EUR per million input and output tokens, 4.00 and 20.00 from day 3;
`local/qwen` estimated at 0.20 both ways; `acme/flat` a subscription; the window
ends on day 7.

| Task | What happens | Disposition | Cost (EUR) |
| --- | --- | --- | --- |
| A, GitHub #12 | Decision rejected; a person starts it again; accepted, later merged | `accepted_by_human`, merged | 0.45 + 0.90 metered |
| B, GitLab one, project 7 #12 | Delivered; accepted; shares its merge request with C | `accepted_by_human` | 0.30 estimated |
| C, GitLab one, project 7 #13 | The harness chose the model | `accepted_by_human` | unknown |
| D, GitLab two, project 7 #12 | Rejected, then abandoned | `abandoned` | subscription |
| E, GitHub #14 | Closed, reopened, merged, no verdict | `merged` | 0.30 metered |
| F, GitHub, renamed repository | Cancelled without tokens; started again on day 4 | `unresolved` | unknown, then 0.60 metered |
| G, queued by hand | Unpriced model, a decision nobody made, hidden attempts | `unresolved` | unknown |

Totals:

- 7 tasks: 3 accepted by a person, 1 merged without a verdict, 1 abandoned,
  2 unresolved.
- 2 accepted changes (A; B and C together) and 2 merged changes (A, E).
- 9 attempts, 2 retries, 9 executions, 2 failed.
- 6 decisions requested, 5 made, 2 rejected, 1 pending.
- 3 interventions (A's restart; F's cancellation and restart), 2 rework (A after
  the rejection, E's reopening), 1 reopening.
- Waiting 35 + 20 + 15 minutes, plus G's decision from minute 60 to day 7.
- Median decisions per accepted task: A 3, B 1, C 0, so 1.
- 1,561,000 input and 547,000 output tokens over 8 executions with usage.
- 2.25 metered and 0.30 estimated; 5 executions priced, 1 subscription,
  3 unknown; price lists 2026-11 and 2026-12.
- Cost per accepted change: 2.55 / 2 = 1.275, a lower bound.
- Per instance: GitHub 3 tasks, 1 accepted change, 2 merged; GitLab one 2 tasks,
  1 accepted change at 0.30; GitLab two 1 task, nothing accepted, no value;
  1 task without an instance.

The tests also show that a window ending one second earlier leaves out an
attempt that had not ended, a later verdict or reopening does not reach back into
an earlier window, and computing twice gives the same numbers.

## Not covered

- Cost is unknown for every execution whose model the harness chose.
- Runs started before this change carry no `startedBy`; a person's restart among
  them is counted only when it was a rerun.
- A merge request shared by two tasks is shown in the dataset; the store and API
  tests do not build one.

- Active human time and corrective edits are not observed. Measuring them needs a
  signal ORBIT does not have (time tracking, or reading commits from the code
  host).
- A code-host state is as fresh as the last verification. ORBIT does not poll
  merged or closed change requests on its own.
- No screen shows the measures yet; Home is #671 and the benchmark that uses them
  is #677.
- The measures were exercised against PostgreSQL and stand-in records only, not
  against a live code host or a real model's usage.
