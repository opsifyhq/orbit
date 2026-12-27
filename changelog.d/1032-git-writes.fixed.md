- When a person refused a push or a commit, the agent may ask again after it corrected the
  change. The same change stays refused.
- A tool call with an incomplete or unreadable GitHub repository or GitLab project is
  refused. It no longer goes to the default of the connection.
- The tools, the checkout and the push read the allowlist of a connection in the same way.
  A GitLab project that is allowed by its id can be checked out, pushed to and used for a
  merge request.
- `draft` for a GitLab merge request marks the title with `Draft: `. The person who approves
  sees that title.
- A combined delivery stops before the approval is used when the base branch moved during
  the review. It also stops when there is nothing to deliver.
- The confirmation of a push, pull request or merge request is stored again when the control
  plane does not answer for a moment. The write itself is never repeated.
- After a push, pull request or merge request without a confirmation, the agent is told that
  the run makes no further one. Nobody is asked to review a write that would be refused.
