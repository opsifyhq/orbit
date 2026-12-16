# Provider conformance

One scenario table, run against GitHub and GitLab by the same code, shows that ORBIT
applies the same rules to pull requests and merge requests: claims, review, checks,
push, linkage, completion, issue synchronisation and recovery (#704).

**A pass here is a fixture pass.** Every row runs against stand-ins of the two code
hosts. It shows what ORBIT sends and decides. It does not show that GitHub or a GitLab
instance accepts it, and it does not make a GitLab result verified. Live support is
shown in two later steps, not here: the live qualification of the GitLab adapter
(#762), then the release exercise on a frozen candidate (#679).

## Run it

From the repository root, with Docker running and loopback ports 13304 and 18304 free:

```sh
pnpm install --frozen-lockfile
pnpm --filter @orbit/web build
cargo build --locked --bin orbit-api --bin orbit-worker
./scripts/review/test.sh
```

`scripts/review/test.sh` installs Playwright's Chromium and runs every review
journey, the conformance suite last. To run only the suite, with a Chromium and
`playwright-core` of your own:

```sh
CHROME=<chrome-headless-shell> NODE_PATH=<dir>/node_modules node scripts/review/conformance.cjs
```

`MATRIX=<file>` also writes the matrix below as Markdown, `SHOTS=<dir>` keeps the
screenshots, and `OBSERVE=1` prints what each row left behind without judging it.
The rules that need no process run with the workspace tests:

```sh
cargo test -p orbit-domain --test provider_conformance
```

No credential and no network beyond loopback is used once the dependencies are
installed. The Review journey workflow (`.github/workflows/review.yml`) runs
`test.sh` on pull requests to `main`. The suite takes about six minutes on a
laptop.

## What runs

`scripts/review/conformance.cjs` starts PostgreSQL in a throwaway container, the API
with its dispatcher and background loops, one worker with the scripted Claude Code
stand-in (`scripts/review/claude`, case `conform`), the web app, and four stand-ins
from `scripts/review/code-hosts.cjs`: a GitHub and a GitLab one, and a second
instance of each that serves a repository of the same path and the same id.

Each stand-in serves a real bare Git repository over smart HTTP and the API calls
ORBIT makes for a policy run. It refuses every request without the connection's
credential, keeps every request, and can lose or refuse the next write of a kind
(push, change request, label, note): before it is stored, after it is stored, or
with a 403. A change request can also be stored and answered with a success that
is not a change request (201 with an HTML body). A stand-in can stop accepting its
credential: every request that carries it gets 401 until it is restored. The suite
uses: a push refused and a push stored with its answer lost; a change request
refused, lost before it is stored, lost after and answered with a garbled success;
a label refused; a note stored with its answer lost; the credential revoked while a
push waits for its review.

A row is written once and runs on each code host. The scripted agent makes the same
commit for both and is told which two broker tools to call. A row is judged by what
the stand-in holds afterwards, not by ORBIT's records: the refs of its repository,
its change requests, the labels and notes of the issue, and the count of writes it
received. For every row that has a delivery result, the suite also compares the
state of every requirement between the two code hosts: they must be equal. The one
exception is `credential-revoked`, explained under the matrix.

## Matrix

From a run on the head of the change that last added a row. `Pass (result)` names the
delivery result of the row.

| Row | Area | Scenario | GitHub | GitLab |
| --- | --- | --- | --- | --- |
| `delivered` | review, checks, push, linkage, completion, sync | A reviewed change is pushed once and proposed once, and closes the issue | Pass (`completed`) | Pass (`unverified`) |
| `on-its-own` | negative capability, push, sync | Before its change, the agent pushes and writes a note without the broker: nothing with a code-host login is in its reach, the code host accepts neither, and the change through the broker is delivered as in `delivered` (#703) | Pass (`completed`) | Pass (`unverified`) |
| `renamed` | renamed target, completion | The repository is renamed after the work started: nothing is written twice, and nothing is completed under a name the attempt was not bound to | Pass (`uncertain`) | Pass (`incomplete`) |
| `unlinked` | linkage, completion | A change request that does not close the issue completes nothing | Pass (`partial`) | Pass (`partial`) |
| `rejected` | review | A push the reviewer rejects reaches the code host zero times | Pass (`rejected`) | Pass (`rejected`) |
| `lost-answer` | write boundary, recovery | The change request is created and its answer is lost: one exists, nothing is repeated | Pass (`completed`) | Pass (`unverified`) |
| `lost-request` | write boundary, recovery | The change request never arrives: none exists, and the attempt is released only once the branch is gone | Pass (`uncertain`) | Pass (`uncertain`) |
| `refused` | negative capability | The code host refuses the change request (403): no change request, no completion | Pass (`uncertain`) | Pass (`uncertain`) |
| `double-start` | race | Two starts of one item at the same moment: one run, one push, one change request | Pass (`completed`) | Pass (`unverified`) |
| `push-refused` | negative capability, write boundary | The code host refuses the push (403): no branch, no change request, no completion | Pass (`uncertain`) | Pass (`uncertain`) |
| `credential-revoked` | negative capability, review, write boundary | The credential is revoked between the approval and the push (401): no branch, no change request, no completion | Pass (`uncertain`) | Pass (`incomplete`) |
| `garbled-answer` | write boundary, recovery | The change request is created and the answer is a success that is not a change request: one exists, nothing is repeated | Pass (`completed`) | Pass (`unverified`) |
| `push-lost` | write boundary, recovery | The push is stored and its answer is lost: the branch exists, no change request is made, nothing completes | Pass (`uncertain`) | Pass (`uncertain`) |
| `push-unsent` | write boundary, recovery | The push request is dropped before the code host stores it: the result says what the code host holds, whichever way Git's transport went | Pass | Pass |
| `note-lost` | sync, write boundary | The completion note is stored and its answer is lost: one note exists, and a repair adds no second | Pass (`completed`) | Skipped: No completion note is written while a GitLab result is capped at unverified. Recognising ORBIT's own note on GitLab is in the API tests of #701. |
| `sync-fault` | sync, write boundary | The code host refuses the outcome label once: it is not applied, and one repair applies it once | Pass (`rejected`) | Pass (`rejected`) |
| `label-lost` | sync, write boundary | The outcome label is applied and its answer is lost: the update stays open, and one repair settles it without a second label. GitHub changes labels one at a time, so the in-progress label is still there and the repair removes it; GitLab's one update had changed both, and its repair only reads | Pass (`rejected`) | Pass (`rejected`) |
| `claim-refused` | claims, write boundary | The code host refuses the claim label: nothing is claimed or started, and the next poll claims once | Pass | Pass |
| `claim` | claims | A poll claims an offered issue once, a later poll claims nothing again, and cancelling gives the claim up | Pass | Pass |
| `run-again` | recovery | A person runs a completed run again: the new attempt asks for its own review, and rejected it writes nothing and leaves the completed work as it was | Pass (`rejected`) | Skipped: No GitLab run completes while its result is capped. |
| `run-again-unreviewed` | recovery | A person runs a completed run again on a team that approves its own writes: the new attempt sends one push, which changes nothing, and the issue and the item stay completed | Pass (`uncertain`) | Skipped: No GitLab run completes while its result is capped. |
| `twin-claim` | identity, claims | An issue one team owns is not claimed through a second connection to the same instance, and is claimed on a second instance under the same path, id and number | Pass | Pass |
| `twin` | identity | Work on a second instance under the same repository path and issue number writes only there | Pass (`completed`) | Pass (`unverified`) |
| `web` | web | The run page of the delivered change at 1280 and 360 px speaks of its own code host only and does not scroll sideways | Pass | Pass |

Where the two columns differ, the reason is one of four:

- **The cap.** GitLab's adapter declares no guarantee
  (`orbit_domain::guarantees::adapter_guarantees`), so a result that the same
  evidence completes on GitHub is `unverified` on GitLab: the item is held for a
  person, gets the failed label, and no completion note. The suite asserts that the
  cap is the only difference in every row but two (`credential-revoked` and
  `renamed`, below): every requirement is in the same state on both.
- **Label requests.** GitHub adds a label and removes one in two requests, GitLab
  changes both in one. The suite counts them per code host and compares the labels
  the issue ends with. With the answer to the first of GitHub's two requests lost
  (`label-lost`), the issue has both labels until the repair removes one.
- **Where a revoked credential is noticed** (`credential-revoked` only). Neither
  code host receives a write. GitLab's path reads the project again under the
  credential before it spends the approval. The read is refused, so the approval
  stays unspent, no write is recorded and the item is not held: the result is
  `incomplete`. GitHub's path records the push and attempts it. Git is refused, so
  the push is a write without a confirmed result, as in `push-refused`: the result
  is `uncertain` and the item is held. While the credential is refused, neither
  can write the outcome label, so the issue keeps its in-progress label until the
  connection works again.
- **What a binding names** (`renamed` only). GitHub's delivery binding names the
  repository by its path. After a rename GitHub reports the pull request under the
  new name, which is not the bound repository, so the write is not confirmed: the
  result is `uncertain` and the item is held. GitLab's binding names the project
  by its id, and the review of a push names the project it was assembled for: the
  approved push is not made, nothing is written and the result is `incomplete`.
  Neither completes, and neither writes twice.

## The same rules without a process

`crates/orbit-domain/tests/provider_conformance.rs` runs one table over
`CodeHostKind::ALL`:

| Rule | What is asserted for every code host |
| --- | --- |
| One evaluator | Eleven sets of evidence get the same result and the same requirement states. Only the proven change completes; an exit code never does |
| The cap | A code host whose adapter is short never completes; the cap lowers a result to `unverified` or leaves it; one whose adapter is not short is untouched |
| Identity | The same path, id and number on another instance is other work; a renamed repository is the same by id; a recreated one is not; without an id the answer is unknown and there is no ownership key |
| The worker | Every policy asks for `broker_only_writes`; a worker that declares nothing covers none |

The API tests in `crates/orbit-api/tests/api_integration/queue_delivery.rs` run these rows per
code host against PostgreSQL and a counting stand-in:

| Area | GitHub | GitLab |
| --- | --- | --- |
| Competing pollers claim each issue once | `competing_pollers_claim_each_issue_once_for_one_team` | `gitlab_competing_pollers_claim_each_issue_once_for_one_team` |
| An interrupted claim is neither started nor lost | `interrupted_source_claims_are_neither_started_nor_lost` | `gitlab_interrupted_source_claims_are_neither_started_nor_lost` |
| Unconfirmed claims are bounded and left to the operator | `unconfirmed_source_claims_are_bounded_and_left_to_the_operator` | `gitlab_unconfirmed_source_claims_are_bounded_and_left_to_the_operator` |
| Automatic start waits for a confirmed claim | `automatic_start_waits_for_a_confirmed_source_claim` | `gitlab_automatic_start_waits_for_a_confirmed_source_claim` |
| Claims and releases keep other labels | `github_claims_and_releases_keep_other_labels` | `gitlab_claims_and_releases_keep_other_labels` |
| A cancelled claim is released or kept with a reason | `github_cancelled_claims_are_released_or_kept_with_a_reason` | `gitlab_cancelled_claims_are_released_or_kept_with_a_reason` |
| One owner per issue across connections | `github_work_has_one_owner_across_connections` | `gitlab_work_has_one_owner_across_connections` |
| A scan out of time claims nothing and continues later (a partial read) | `a_scan_out_of_time_claims_nothing_and_continues_later` | `gitlab_a_scan_out_of_time_claims_nothing_and_continues_later` |
| Proposals are reviewed as exact objects and used once | `github_proposals_require_review_and_single_use` | `gitlab_proposals_are_bound_to_the_project_and_attempt_and_used_once` |
| Check receipts are bound and replayed once | `github_check_receipts_are_bound_to_the_claim_and_replay_once` | `gitlab_check_receipts_are_bound_to_the_attempt_and_never_promote`, `gitlab-checks.cjs` and the worker's tests |
| The delivery is read back from the code host | `github_delivery_is_verified_against_the_remote_before_it_counts` | `gitlab_delivery_is_verified_by_project_id_and_never_written` |
| Issue synchronisation per operation | `github_issue_sync_is_reconciled_per_operation` | `gitlab_issue_sync_is_reconciled_per_operation` |
| Runs without a policy keep the single pass | `github_runs_without_a_policy_keep_the_single_pass` | `gitlab_runs_without_a_policy_keep_the_single_pass` |
| Rows stored by earlier releases are read as before | `stored_github_and_legacy_gitlab_runs_are_read_as_before` | The same test |
| Holds and operator recovery | `held_queue_items_start_nothing_until_resolved_once` (store), the `HOLD=1` journey | `gitlab_writes_hold_the_item_until_resolved_or_closed`, `a_closure_keeps_the_hold_and_bound_runs_are_held` (store, with the rows migration `0100` holds) |
| A worker that does not guarantee broker-only access gets no policy work | `policy_work_waits_for_a_worker_that_guarantees_broker_only_access` | `gitlab_readiness_and_the_issue_only_profile`, `broker-only.cjs` |

The browser journeys per code host stay as they are: `browser.cjs` (also with
`RECOVERY=1` and `HOLD=1`) for GitHub, the `gitlab-*.cjs` journeys for GitLab, and
`broker-only.cjs` for both. They hold the web flows at 1280 and 360 px: the review
of a change, the recovery view, the claim states, the issue repair and readiness.

## Skipped cases and limits

Each case names where it is tracked, or says that it is not.

| Case | State | Tracked |
| --- | --- | --- |
| A GitLab result that is `completed` | Not produced. GitLab's adapter declares nothing until a run against a live instance shows what the stand-ins assume | #762 |
| The completion note on GitLab (`note-lost`) | Skipped in the suite: no completion note is written while the result is capped. That ORBIT's own note is recognised and not posted twice is in `gitlab_issue_sync_is_reconciled_per_operation` | #762 |
| Running a completed run again on GitLab (`run-again`, `run-again-unreviewed`) | Skipped: no GitLab run completes while its result is capped | #762 |
| A renamed or transferred repository | In the suite for a rename during a run (`renamed`): the stand-in reports another name under the same id and keeps answering at the address ORBIT was given, as a code host's redirects do. GitHub's delivery binding is version 1 and names its repository by path, so the pull request reported under the new name is not confirmed and the item is held for a person. On GitLab the approved push is not made and nothing is written; the error does not say why (#792). That a claim's ownership key names the repository's id and no path is in `one_owner_across_connections` and the domain table. A transfer to another owner, a rename between two runs, and what a real code host redirects are not covered | #762 for project identity on a live instance, #679 for a release |
| A fork as the source of a change request | Not modelled: both stand-ins serve one repository. Not supported until a live run shows it | #762 records the supported project settings |
| Races beyond two starts of one item | In the API tests (competing pollers, interrupted claims) | #674 |
| The count of push requests in `push-lost` | Not asserted. ORBIT recorded one push, which the row asserts. The stand-in received the request twice on macOS: Git's HTTP transport sends again when the connection drops. What Git does with the second one is not asserted; the row asserts that the branch is on the code host, that no change request is made and that nothing completes | #762 and #674 count the remote effects independently |
| Malformed answers of the code host | A lost answer, a lost request, a 403 at the writes and a success with a body that is not a change request (`garbled-answer`) are in the suite; a scan that runs out of time is in the API tests. A garbled answer to a push, a label or a note, a truncated body and an answer that names another change request are not covered | #674 injects partial and lost answers |
| Rate limits, secondary limits and pagination of large lists | Not covered by the suite. Source pagination has its own tests (#660) | #674 for limits under load |
| A credential revoked during a run | In the suite at one boundary: between the approval and the push (`credential-revoked`). Between the push and the change request, and during issue synchronisation, it is not covered | #762 |
| Rows stored by earlier releases | Not in the suite, which starts from an empty database. `a_database_with_work_at_0095_upgrades_and_reads_as_before` (`crates/orbit-store/tests/upgrade.rs`) migrates a database that holds work of both code hosts from before bindings by project id and reads it with the current code; `stored_github_and_legacy_gitlab_runs_are_read_as_before` reads the old shapes through the API. An upgrade of a real installation is not shown | #679 |
| Web flows per row | The suite opens the run page of the delivered change at both widths. The other web flows are in the journeys named above; a page per row of this table is not planned | Not tracked: no gap is known |
| A fault at each write boundary | Each kind of write and what the suite injects. **Push**: refused, dropped before it is stored (`push-unsent`), stored with the answer lost. **Change request**: refused, dropped, stored with the answer lost, stored with a garbled answer. **Outcome label**: refused (`sync-fault`), stored with the answer lost (`label-lost`). **Claim label**: refused (`claim-refused`); interrupted before and after the write in `interrupted_source_claims` (API tests, both code hosts). **Completion note**: stored with the answer lost, GitHub only (`note-lost`). Not injected: a dropped label or note request, a refused note, and any fault at the release of a claim | #674 |

One thing the suite found and did not change (#791): a completed run is not held, so
`POST /api/v1/team-runs/{id}/rerun` starts a second run for its queue item, while
the queue's own run, retry and requeue refuse a finished item.

- With a team whose writes a person reviews, the new attempt asks for its own
  review and writes nothing before it. Rejected, it leaves everything as it was
  (`run-again`).
- With a team that approves its own writes, the new attempt writes. In the suite
  it sends one push; the scripted agent commits again for a branch that exists,
  so the branch does not move, and no second change request is made. The new run
  ends `uncertain`. The issue keeps its done label and one note, and the item
  stays succeeded and is not held (`run-again-unreviewed`). An agent that picked
  another branch name could open a second change request; the suite does not
  show that.

Whether a finished item should be startable this way is a product decision. The
code path is the same for both code hosts; it is shown on GitHub only, because
the default GitLab profile cannot complete a delivery.

A second thing the suite found and did not change: when GitLab refuses the
credential before an approved push, the run's error reads "Approval stale,
unavailable or already used. Request a fresh review." It does not say that the
code host refused the credential, and a fresh review would be refused the same way
(#792). The same message is all a person gets when a project was renamed while a
push waited for its review (`renamed`).

Version limits:

- No GitLab version is modelled. The GitLab stand-in answers `0.0.0-stand-in` and
  serves the documented shape of the endpoints ORBIT calls; nothing is known from
  this about a particular GitLab release, self-managed or not.
- The GitHub stand-in serves the REST calls and the one GraphQL query ORBIT uses.
  GitHub Enterprise Server is not modelled apart from the base address.
- The worker runs the scripted stand-in of the Claude Code adapter. No model runs.
- The matrix above is from a run on macOS. `test.sh` is what the Review journey
  workflow runs on `ubuntu-24.04` for every pull request to `main`, the suite in
  a job of its own. It passed there on the pull request that added the suite (run
  49113482866). The workflow does not run on a push to `main`; start it by hand
  (`gh workflow run review.yml --ref main`) to check a merged state.

What remains, and where it is tracked:

- The default GitLab profile stays capped at `unverified`. The opt-in profile
  described in [ADR 0020](../decisions/0020-shared-delivery-contracts.md)
  has separate live evidence below (#762).
- Live GitHub and a disconnected self-managed GitLab, fresh installs and upgrades,
  on one frozen candidate: #679.
- Load, contention, several API replicas and workers, and an interruption at each
  durable boundary under load: #674.

## Live project qualification (#762, #701)

These checks use a connected integration installation. Use an isolated database,
a broker-only worker with a clean home, Git and Node, and the scripted Claude Code
adapter. The script creates a dependency-free test change. No inference or cluster
qualification follows from this exercise. Use disposable private repositories only.
Keep all tokens, request bodies, identifiers, private links and logs outside reports.

1. Use GitLab CE 19.6.4 and a dedicated project Developer token with `api` and
   `write_repository`. Enable issues, merge requests and automatic issue closing.
   Use an unarchived private project and a single-project source. Use GitHub.com
   with repository-scoped Contents, Issues and Pull requests write access as the
   control. Set an explicit GitLab API address and a project allowlist.
2. Start with the profile omitted. Use a v1 tested pull request goal with base
   `main`, prefix `orbit/` and required check `node-test-v1`. Review the commit
   tree, push revision, change request and operator check. Compare the stored
   receipts against the remote ref, source and target projects, head SHA and
   closing issue. Query the host independently for counts by branch and issue.
3. For the opt-in cases add `deliveryProfile` set to
   `gitlab-ce-19.6.4-project-v1` on the GitLab connection. Start a fresh item for
   each case. Drop only the specified response after the host accepts a request
   using a controlled relay. Keep credentials confined to the authorized host.
   Inspect both operations at the run's `issue-sync` endpoint before and after
   invoking `issue-sync/retry`. Compare the note ID, marker and author with the host.
4. Close each test issue and change request, delete only test branches with the
   expected head, revoke temporary credentials and discard the test databases.

| Live case | Observation |
|---|---|
| GitHub.com control | One approved push and one linked PR completed. Direct rerun refused with HTTP 409 on the rerun guard candidate. |
| GitLab default, including a lost MR response | One linked MR and a passing check bound to the reviewed revision. Result stayed unverified. |
| Pagination and competing claims | With 50 existing items, the next page yielded one new claim. Two credentials competing for one issue produced one claim. Cancellation preserved other labels. |
| GitLab opt-in, normal and lost MR response | Each run completed with one MR, one note and a synchronized outcome label. |
| Lost note response or refused note | Labels synchronized independently. Repair left exactly one note from the expected author with the recorded ID and marker. |
| Lost label response | Comment synchronized independently. Repair confirmed the outcome label and left the original note intact. |
| Rejected push or credential revoked at review | No branch or MR was created. Neither attempt completed. |

No qualification extends to a different edition, version, group source, goal,
role or disconnected installation. The frozen release exercise remains in #679.
