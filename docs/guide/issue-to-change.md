# From an issue to a pull request or merge request

This walkthrough takes one labelled issue and ends with a pull request on GitHub or a
merge request on self-managed GitLab. An agent team picks the issue up, an agent makes
the change on a worker, and a person approves each write before it leaves the worker.

Read this first:

- **GitHub:** the path has been run once against a live repository, with OpenCode 2.3.0
  and one agent. The approvals in that run were decided through the API, not in the
  browser. See [What has been verified](#what-has-been-verified).
- **GitLab:** the path is tested against a stand-in for GitLab. With a scripted agent, not
  a model, it also ran against a live GitLab CE 19.6.4 for one narrow project setup. See
  [What has been verified](#what-has-been-verified).
- Use a repository or project made for this test. The run makes real writes.

To only read one issue, with no model and no writes, use **Read a GitHub issue** or
**Read a GitLab issue** on Start work instead; see
[Start work](start-work.md#read-your-first-github-issue).

## What you need

| Thing | Why |
|---|---|
| A real harness and a model | The mock harness cannot change code. Follow [From the demo to a real run](first-real-run.md) first. |
| Permission to create a connection, an agent, an agent team and a worker setup | The Owner role has all of them. For other roles see [what each role can do](rbac.md#what-each-role-can-do). |
| A token for the code host | It must read and write repository contents, issues and pull requests (GitHub) or have the Developer role on the project (GitLab). The queue changes issue labels, so issue write access is needed even when the push is rejected. |
| One issue label | An issue is picked up when it carries every label you list. The form suggests `agent-ready`. |

## 1. Create the connection

Open **Connections** and choose **New connection**.

1. **Service**: pick GitHub or GitLab.
2. **Account**: enter a **Name** and the token as **Credential**.
   - GitHub: set **Allowed repositories** to the one repository, as `owner/repo`.
   - GitLab: enter the **GitLab URL** of your instance. A connection without the URL
     reads nothing: no public host stands in for your instance. Then, in the **Advanced**
     section, add `"allowedProjects": ["group/project"]` with the one project to
     **Config**.
3. **Capabilities**: tick what agents may do with this connection.

   | | GitHub | GitLab |
   |---|---|---|
   | Read | `issues.list`, `issues.get`, `pulls.list`, `pulls.get`, `repo.checkout` | `issues.list`, `issues.get`, `merge_requests.list`, `merge_requests.get`, `repo.checkout` |
   | Write | `repo.commit`, `repo.push`, `pulls.create` | `repo.commit`, `repo.push`, `merge_requests.create` |

   Optional: for one review instead of three, also tick **Commit, push and open pull
   request** (on GitLab: **Commit, push and open merge request**; `repo.deliver`) here and on the agent in step 2. It works only together with
   the three write capabilities above. See
   [One review for commit, push and request](approvals.md#one-review-for-commit-push-and-request).

4. Choose **Create connection**, then **Test** on its page.

The test shows that the token is valid. It does not show that the token may write. A
token that can list issues but not label them fails later: the queue's poll reports a
`403` and nothing is claimed. See [Connections](connections.md).

## 2. Create the agent

Open **Agents** and choose **New agent**. **Guided setup** opens; choose **Set everything
myself** for the full form, Agent Studio. See [Agents](agents.md) for every field.

1. **Instructions**: tell the agent to run the project's test before and after the edit,
   to use the ORBIT tools for commit, push and opening the pull or merge request, to use
   the branch the issue names, and to stop when a write is rejected.
2. **Model**: the provider and model from
   [From the demo to a real run](first-real-run.md#4-set-the-model-on-the-agent).
3. **Connectors and skills**: tick the connector, choose the connection from step 1 and
   tick the same capabilities under "Allowed capabilities", `repo.deliver` included when
   you ticked it on the connection.
4. **Autonomy and limits**: set the level to 3 (Prepare) and **Approval mode** to "Ask for
   approval for every write and side effect". At Prepare, the harness's own shell commands
   and file edits ask for approval too, not only the writes to the code host.
5. Choose **Create agent**.

## 3. Create the agent team with a work source

An agent team owns the queue of issues. One agent is enough. Open **Agent teams** and
choose **New agent team**. See [Agent teams](agent-teams.md).

1. **Goal**: a **Name** and the **Goal**, for example "Fix the issue, test it and open a
   pull request."
2. **Agents**: add the agent from step 2.
3. **Repository and work**:
   - **Repository**: `owner/repo` (GitHub) or the project path (GitLab), and the **Base
     branch**, for example `main`.
   - Under **Work source**, turn on **Pick up issues automatically**. Choose the
     **Provider** and the **Connection**. Enter the **Repository** (GitHub) or the
     **Project** (GitLab; a **Group** works in place of a project).
   - **Ready labels**: the label from "What you need".
   - **Max items**, **Max attempts** and **Poll every (seconds)**: for a first try, one
     item and one attempt.
   - **Start runs automatically**: turn it on to run an issue as soon as it is found.
     Leave it off to start each item yourself from the queue.
4. **Worker and limits**: pick the **Harness** of your worker. Optionally pick a **Worker
   setup** and turn on **Start the worker automatically**.
5. Choose **Create agent team**.

ORBIT puts three more labels on the issue itself: `agent-in-progress` when it claims the
issue, `agent-done` and `agent-failed` when the work ends. To use other names, change
**Label while working**, **Label when done** and **Label when failed** in the same section.

**Result check** (optional) makes ORBIT check the result on the code host when the run
ends. Choose **A pull or merge request with passing tests**, then the target branch, the
prefix of the agent's branch and the tests the worker must run. Without a check, the team
page shows **Not verified**. A run under a result check is taken only by a worker that
keeps the code host's credential out of the agent's reach, and its image must hold the
test tool and the project's test dependencies. See [Readiness](agent-teams.md#readiness) and, for GitLab,
[Completion policy on a GitLab work source](agent-teams.md#completion-policy-on-a-gitlab-work-source).

GitLab limits: a board cannot be used to select issues, and a project is best named by
its path, not its number. See [GitLab work sources](agent-teams.md#gitlab-work-sources).

## 4. Check that work can start

Open the team's page. The **Readiness** card asks the code host one read-only question
with the connection's credential. It shows the instance, what the credential may do and,
per worker, whether it may take the work. Fix what it lists under **Setup needed** and
choose **Check again**.

## 5. Label an issue

Create an issue in the repository or project. Say what to change and how to test it, and
name the branch to use. Add the ready label.

At the next poll, ORBIT adds the claim label to the issue and puts the issue in the
team's **In the queue** card. With **Start runs automatically** on, the team run starts.
Otherwise choose **Run** on the item, or **Run N pending**.

One issue has one owner. If two of your teams reach the same repository, the first to
queue the issue keeps it.

## 6. Approve each write

The run pauses at every write. Open **Review**, then **Approvals**. Each card shows the
exact action and where it happens.

Expect a card for every write to the code host and, at Prepare, for each shell command and
file edit of the harness too. Have the approver ready before you label the issue, or leave
**Start runs automatically** off and start the item when they are.

| Request | What approving does |
|---|---|
| A shell command or file edit | The harness runs that one command or edit in the worker's workspace. |
| `repo.commit` | Creates one commit in the agent's checkout from exactly the staged files. Nothing leaves the worker. |
| `repo.push` | Pushes exactly one commit to the branch shown. |
| `pulls.create` (GitHub) or `merge_requests.create` (GitLab) | Opens the pull or merge request between the two branches shown. It does not merge it. |
| `repo.deliver` | Does the three above with one decision: creates the commit shown, pushes it and opens the pull or merge request. Only for agents you gave this capability ([details](approvals.md#one-review-for-commit-push-and-request)). |

For commit, push and the pull or merge request, the card shows the repository or project
that ORBIT resolved, the branch, the base and the changed files with their diffs. Read
them, tick **I read the whole change** and choose **Approve**. Choose **Reject** to refuse:
the agent is told, and it cannot ask for the same action again in that run.

A request waits for 15 minutes, unless this installation sets another time. After that it expires and counts as a rejection;
see [An approval expired](troubleshooting.md#an-approval-expired). The run's time limit is
paused while a request waits, up to a total; once that is used up, further requests are
denied and waiting counts toward the limit. A new agent has 5 minutes of working time; raise it in Agent
Studio, under **Autonomy and limits → Run limits**, when the change and its tests need
more. How to review a change
in detail, including changes too large to show, is in
[Review a GitHub change](approvals.md#review-a-github-change) and
[GitLab changes](approvals.md#gitlab-changes).

## 7. Check the result

When the run ends:

- On success the issue gets a comment and the done label. On failure it gets the failed
  label, or ORBIT takes its claim label off again.
- The team run page shows each step and its execution. See
  [Team runs](executions.md#team-runs).
- Look at the code host yourself: one branch, one pull or merge request against the base
  branch, and the test passing on that commit. Do not rely on the agent's summary alone.

An item held after a write, or after a worker was lost, shows **Recover** in the queue.
See [Recover a queue item](agent-teams.md#recover-a-queue-item).

## What has been verified

| Path | Evidence |
|---|---|
| GitHub: labelled issue to a pull request, each write approved | One live run on 12 December 2026 with OpenCode 2.3.0, a harness-managed model, one agent, a long-lived Docker worker and approvals decided through the API. See [the recorded run](../development/github-smoke.md#recorded-run-12-december-2026). |
| GitHub: a rejected push leaves no branch and no pull request | The same live run. In that run a rejected shell command in an earlier attempt still ended with the done label on the issue. |
| GitHub: approving in the browser | Tested in a browser against local stand-ins, not against live GitHub. See [GitHub support](github-support.md). |
| GitLab: issue to merge request | Tested against a stand-in for the GitLab API with real Git repositories. With a scripted agent it also ran against a live GitLab CE 19.6.4, for one narrow project setup; see [the record](../development/provider-conformance.md#live-project-qualification-762-701). No run with a model against a live GitLab is recorded. |
| One review for commit, push and request (`repo.deliver`) | Checked with real Git against stand-ins for GitHub and GitLab, not against a live host. |
| Other models, other harness versions, launched workers, Kubernetes, protected branches, teams of several agents | Not verified for this path. |

The procedure the maintainers use to repeat the live GitHub run is
[Verify a GitHub issue through to a pull request](../development/github-smoke.md).
