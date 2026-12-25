- Runs with OpenCode report all their tokens (#997). Cached input and reasoning were left out,
  so a run that reads most of its input from the cache showed only a small part of it.
  **Upgrade:** new runs can show many more tokens than before, and so can the cost of a
  task, which counts cached input at the full input price. Earlier runs are not changed.
- A worker launch no longer shows an error that has passed (#997). A failed status check left
  its message on the launch, also when the next check found the worker running.
