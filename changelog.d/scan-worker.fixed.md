- A team with two repositories that would share a workspace directory (such as
  `acme/web` and `partner/web` without a `path`, or one path inside another) fails
  its checkout with a clear message instead of using the first clone for both.
- A long-running harness instance is replaced when the credential of its model or of
  a subagent model is rotated, instead of keeping the old one until it restarts.
- Audit rows of a tool call name the connection of the binding that served it. With
  GitHub and GitLab both bound, a GitLab call was recorded under the GitHub
  connection because both serve capabilities of the same name.
- A reviewed GitHub pull request is confirmed when GitHub spells the repository in
  another case than the connection does, instead of being reported as an unconfirmed
  identity after it was created.
- A reviewed GitHub or GitLab push of a repository whose default branch is not `main`
  can be reviewed when the run names no branch: the change is compared with the
  remote's default branch instead of a `main` the shallow checkout does not have.
- A GitHub pull request without a `base` and a GitLab merge request without a
  `targetBranch` target the branch the run's checkout of that repository was cloned
  from (a team repository's own `branch`, the run's branch when the run has no
  repository list, else the remote's default branch) instead of `main`. The worker
  writes that branch into the call, so the reviewer, the write receipt and the code
  host all see it. A repository the run has not checked out still gets `main`.
- A reviewed push of a team repository without a `branch` of its own is compared with
  the remote's default branch, from which the repository was cloned, instead of the
  team's `branch`, which the shallow clone does not have and which made the review
  evidence incomplete.
- The Start work issue lookup works with GitHub Enterprise connections. It required
  the issue's web address to be on `github.com` and refused every issue of another
  instance.
- A native tool call that auto mode denies is recorded once in the run's events and
  the audit log, not twice.
- Agent memory is read and stored when the task or the run's summary contains a NUL
  character; the worker replaces it as in every other request, instead of the API
  refusing the request.
- The worker reads GitHub, GitLab and X answers up to 8 MiB. A larger answer is
  reported as too large instead of being read whole into memory or, when it could
  not be parsed, passed on as an empty response.
- A run cancelled before its single-execution worker (a docker driver container or a
  Kubernetes Job) started it ends `cancelled` without an "execution runner failed"
  error event, now that the API refuses the context of such a run. The docker driver
  also stops reporting a runner failure for a run that ended or was asked to stop
  before its container exited unsuccessfully.
