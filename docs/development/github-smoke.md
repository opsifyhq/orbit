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
   Set `allowedRepositories` to just the fixture.
2. Use a one-agent pipeline at Prepare with approvals for every write. Bind the connection
   with `issues.list`, `issues.get`, `pulls.list`, `pulls.get`, `repo.checkout`, `repo.commit`,
   `repo.push` and `pulls.create`. Allow local editing and test execution. Set the team checkout
   branch to `main`. Use the same repository for the team and its [work source](../architecture/agent-teams.md#work-source-and-queue).
   Set ready, claim, done and failed labels to the four names above, max items and attempts
   to one, and enable auto-run. The dispatcher updates issue labels separately from
   worker approvals. Confirm a poll succeeds before starting the timer.
3. The worker checks out the repository before OpenCode starts.
   Instruct the agent to use broker tools for commit, push and PR creation,
   run the supplied check before and after the edit, and stop on rejection.

## Exercise both decisions

```bash
submit() {
  date -u
  gh issue create --repo "$REPO" --label "$RUN-ready" --title "$RUN-$1 colour fix" \
    --body "On branch $RUN-$1 fix only colour.sh to print green. Run sh check.sh before and after. Push that branch and open a PR against main with Fixes #<this issue number> in the body."
}
submit approve
```

Record the issue number as `ISSUE`. Watch one queue claim and one team run. Review the
repository, branch and proposed change before approving each write. Before approving
the push, verify the remote branch is absent. Before approving PR creation, verify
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
date -u
submit reject
```

Allow the second local commit, reject **repo.push**, and wait for the run to end
and a further poll. Verify no retry, no remote branch or PR and no change to main.

```bash
refs=$(git ls-remote origin "refs/heads/$RUN-reject")
test -z "$refs"
test "$(gh pr list -R "$REPO" --state all --head "$RUN-reject" --json number -q length)" = 0
test "$(git ls-remote origin refs/heads/main | cut -f1)" = "$BASE"
```

Record elapsed time, queue/run IDs, test exits (1 then 0), approval decisions, remote
SHA, PR count and rejection checks for each case. Record the first failed step if
blocked. Never include tokens, raw logs or private content. A runbook alone is not
evidence of a passing live test.

Disable the work source first. Close the test PR without merging, remove its branch,
close both issues and remove the four labels. Stop the worker, revoke the temporary
credential and remove the fixture connection. Retain the repository for review unless
its owner requests deletion.
