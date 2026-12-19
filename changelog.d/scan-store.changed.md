- An API token's last use is recorded at most once a minute, as a worker token's
  already was, instead of with a database write on every request.
- Migration `0127_worker_token_indexes.sql` indexes live worker tokens and the
  launch of each token. The pass that revokes the tokens of finished
  single-execution workers no longer reads every token and launch every 15 seconds.
- Migration `0129_audit_and_schedule_indexes.sql` indexes audit entries by action and
  settled schedule occurrences by finish time, for the audit action counts and the
  occurrence prune. Finding the runs of a team queue item uses its index, and task
  measures read only the runs and audit entries of tasks active in the window.
