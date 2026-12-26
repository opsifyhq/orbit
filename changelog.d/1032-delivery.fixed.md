- A GitHub rate limit that is answered with 403 is waited for, instead of being taken as a
  refusal.
- Resolving a held GitLab item updates the issue. A pull request from a fork with the same
  branch name no longer blocks "nothing exists" for a GitHub item.
- An issue gets its completion when a done label was left by another team, and loses its
  claim label when the item is cancelled just after its run ended.
- A result on GitLab names the error of a run that failed after it had pushed.
- Lost work is taken back however many other pieces are active.
