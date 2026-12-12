# Verify a GitHub issue through to a pull request

This opt-in test makes real writes. Use only a designated disposable private repository
with issues enabled, an initial commit on `main`, no workflows or other automation,
and no other users making changes. Never target ORBIT itself. Leave CI on fixtures.
Run the commands in a fresh clone of the disposable repository with GitHub CLI signed in.

## Seed one failing test

Set `REPO` to the approved owner/name. Use a fresh suffix for every pair of runs.
Check that the clone's origin matches the approved repository before pushing.

```bash
set -euo pipefail
: "${REPO:?Set REPO to the disposable owner/name}"
test "$(gh repo view --json nameWithOwner -q .nameWithOwner)" = "$REPO"
test "$(gh repo view --json visibility -q .visibility)" = PRIVATE
case "$(git remote get-url --push origin)" in
  "https://github.com/$REPO"|"https://github.com/$REPO.git"|"git@github.com:$REPO.git") ;;
  *) echo "Unexpected push destination"; exit 1 ;;
esac
git switch main
printf 'printf "red\\n"\n' > colour.sh
printf 'test "$(sh colour.sh)" = green\n' > check.sh
if sh check.sh; then exit 1; fi
git add colour.sh check.sh
git commit -m 'Seed failing colour check'
git push origin main
BASE=$(git rev-parse HEAD)
RUN="orbit-$(date -u +%Y%m%d%H%M%S)"
for state in ready claimed done failed; do
  gh label create "$RUN-$state" --repo "$REPO" --color 4078c0
done
```

## Configure one queue

1. Use a dedicated test installation. Record ORBIT revision, worker image digest, model,
   and OpenCode version (2.3.0). Use an isolated Docker worker with no host workspace
   mounts or shell credentials. Disable both CLI credential switches. Configure a
   repository-scoped connection with contents, issues and pull requests read/write.
   Set `allowedRepositories` to just the fixture. Use the connection's test before
   starting: it only shows that the token is valid. A token without write access to
   issues can still list them; the claim then fails with `403`, the poll error says so,
   and nothing is claimed or run.
2. Use a one-agent pipeline at Prepare with approvals for every write. Bind the connection
   with `issues.list`, `issues.get`, `pulls.list`, `pulls.get`, `repo.checkout`, `repo.commit`,
   `repo.push` and `pulls.create`. At Prepare every shell command and file edit of the
   harness asks for approval too, not only the GitHub writes. Set the team checkout
   branch to `main`. Use the same repository for the team and its [work source](../architecture/agent-teams.md#work-source-and-queue).
   Set ready, claim, done and failed labels to the four names above, max items and attempts
   to one, and enable auto-run. The dispatcher updates issue labels separately from
   worker approvals. Confirm a poll succeeds before starting the timer.
3. The worker checks out the repository before OpenCode starts.
   Instruct the agent to use broker tools for commit, push and PR creation,
   run the supplied check before and after the edit, use the branch the issue names,
   and stop on rejection. The worker excludes generated harness paths even when
   Git ignores them. Keep the policy plugin in place throughout the test.

## Exercise approval, refusal and cancellation

```bash
submit() {
  date -u
  gh issue create --repo "$REPO" --label "$RUN-ready" --title "$RUN-$1 colour fix" \
    --body "On branch $RUN-$1 fix only colour.sh to print green. Run sh check.sh before and after. Push that branch and open a PR against main with Fixes #<this issue number> in the body."
}
submit approve
```

Record the issue number as `ISSUE`. Issues and pull requests share one numbering, so
the second issue is not the next number. Watch one queue claim and one team run. Review the
repository, branch and proposed change before approving each write. Follow the
[Git review procedure](../guide/approvals.md#review-a-github-change) and confirm
the actual staged tree for a commit or the reviewed commit SHA for a push or PR.
Before approving
the push, verify the remote branch is absent. Restart the API while the push awaits
approval. Confirm that the same approval ID and proposed change survive the restart.
Decide it only once. Before approving PR creation, verify
no PR exists. Stop if anything targets a different repository. Verify remote state
independently of the agent's summary.

```bash
: "${ISSUE:?Set ISSUE to the approved issue number}"
git fetch origin main "$RUN-approve"
test "$(git rev-parse origin/main)" = "$BASE"
test "$(git diff --name-only "$BASE" "origin/$RUN-approve")" = colour.sh
git diff "$BASE" "origin/$RUN-approve"
# Review the diff before running the changed script inside the isolated worker.
# Confirm the recorded test passed on the exact commit returned below.
gh pr list -R "$REPO" --state all --head "$RUN-approve" --json body,baseRefName,url,headRefOid |
  jq -e --arg sha "$(git rev-parse "origin/$RUN-approve")" --arg issue "$ISSUE" \
  'length == 1 and .[0].baseRefName == "main" and .[0].headRefOid == $sha and (.[0].body | test("Fixes #" + $issue + "([^0-9]|$)"; "i"))'
# After a further poll, the issue must show done, no claim and one completion
# comment containing the verified PR URL exactly once. Recheck the PR count.
date -u
submit reject
```

Allow the second local commit, reject **repo.push**, and wait for the run to end
and a further poll. Verify no retry, no remote branch or PR and no change to main.
The harness may exit successfully. The team run and queue item must still fail
and name the refused push. Check the failed label, no claim or done label and
no success comment. Confirm the remote state independently.

```bash
refs=$(git ls-remote origin "refs/heads/$RUN-reject")
test -z "$refs"
test "$(gh pr list -R "$REPO" --state all --head "$RUN-reject" --json number -q length)" = 0
test "$(git ls-remote origin refs/heads/main | cut -f1)" = "$BASE"
```

Run `submit cancel` and cancel the team run with the push awaiting approval.
Reload the pending decision and verify it can no longer be approved. Confirm
the queue item is cancelled, the claim is released and no success comment
appears. After another poll, repeat the remote checks above with `$RUN-cancel`
and verify there was no retry. Repeat all three cases on the upgraded installation
using a fresh label prefix and the preserved database and encryption key.

Record elapsed time, queue/run IDs, test exits (1 then 0), approval decisions, remote
SHA, PR count and rejection checks for each case. Record the first failed step if
blocked. Never include tokens, raw logs or private content. A runbook alone is not
evidence of a passing live test.

Disable the work source first. Close the test PR without merging, remove its branch,
close all three issues and remove the four labels. Revoke the temporary credential on GitHub.
In ORBIT, finish or cancel outstanding executions and remove the test team's bindings
and work source. Archive the agent or edit out its binding. Check connection usage for
other agents, environment mappings and profiles, then delete the connection and stop
the worker. Deletion removes the local credential if unshared. It cannot revoke a
token on GitHub. A dedicated installation can also be removed with its database.
Retain the repository for review unless its owner requests deletion.

## Recorded run, 12 December 2026

One run of this page against a disposable private repository. Times are UTC.

| | |
|---|---|
| ORBIT | `main` at `e46b36db`, images built from that commit for this run |
| Images | `orbit-api` `sha256:70ef55fd…`, `orbit-web` `sha256:a4a20452…`, `orbit-worker-opencode` `sha256:7a9dfc2a…` (local builds) |
| Harness | OpenCode 2.3.0 in the worker image, pipeline mode, one agent |
| Model | `opencode-go/deepseek-v4.1-flash`, harness-managed |
| Worker | one long-lived Docker container on macOS arm64; no host mounts except the read-only OpenCode sign-in file; no worker profile. `GH_TOKEN` and `GITLAB_TOKEN` are only given to a run whose profile sets `allowGh` or `allowGlab`; the environment of the runs themselves was not inspected |
| Installation | its own Compose project, loopback only, dev auth, own database |
| Agent | Prepare (level 3), approval mode `writes` |
| Token | fine-grained, this repository only: contents, issues and pull requests read/write |

**Approved case.** Issue created 09:21:56, claimed 09:22:32, run ended 09:25:00:
3 min 4 s from the issue, 2 min 28 s from the claim.

- One queue item, one team run, one execution.
- `sh check.sh` exit 1 before the edit, 0 after it; 0 again on a checkout of the pushed commit.
- Nine approvals, all approved: five shell commands, one edit, `repo.commit`,
  `repo.push`, `pulls.create`. Before the push the branch did not exist on GitHub and
  the waiting commit was read in the worker's workspace; before `pulls.create` there
  was no pull request.
- Remote state: `main` still at the seed commit; the branch one commit ahead, changing
  only `colour.sh` (one line); exactly one pull request, against `main`, at that commit,
  with `Fixes #<issue>` in the body.
- The issue ended with the done label and the completion comment. The comment did not
  name the pull request.

**Rejected case.** Issue created 09:25:40, claimed 09:26:17, run ended 09:27:17:
1 min 37 s from the issue.

- Six approvals approved (four shell commands, the edit, `repo.commit`), `repo.push` rejected.
- The agent stopped and reported the refusal. After a further poll (09:28:47): no
  remote branch, no pull request for it, `main` unchanged, no second run or retry of
  the item.

**What went wrong on the way.**

- *Token.* The first token could list issues but not label them. The claim failed with
  `403`, the team's poll error named it, and no item or run was created. After the
  token's permissions were corrected the waiting issue was claimed at the next poll.
- *First attempt at the approved case.* The agent added ORBIT's files to
  `.git/info/exclude`. `repo.commit` then failed
  (`git add failed: The following paths are ignored …`), and the agent asked to move
  `.opencode`, `AGENTS.md` and `opencode.json` out of the workspace. That shell command
  was rejected, the agent stopped, and nothing reached GitHub. The run still ended
  `succeeded` and the issue got the done label. The approved case above is the second
  attempt, with the added instruction from step 3.

**Not covered.** One model and one harness version; a long-lived worker, not a launched
one; no worker profile; pipeline mode only; approvals decided through the API, not in
the browser; no restart or duplicate-write case (#627). The repository had no branch
protection, workflows or other users.

**Cleanup done.** Work source disabled, pull request closed unmerged and its branch
deleted, the three issues closed, the four labels removed, team and agent deleted. The
connection could not be deleted, because the agent was deleted first (see the cleanup
order above); the stored token was overwritten and the installation removed with its
database. Revoking the token on GitHub is its owner's step.
