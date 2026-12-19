- An API token's last use is recorded at most once a minute, as a worker token's
  already was, instead of with a database write on every request.
- Migration `0127_worker_token_indexes.sql` indexes live worker tokens and the
  launch of each token. The pass that revokes the tokens of finished
  single-execution workers no longer reads every token and launch every 15 seconds.
