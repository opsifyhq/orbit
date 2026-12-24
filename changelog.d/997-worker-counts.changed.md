- Counting live workers, which every launch does while others wait, no longer reads every
  launch ever made (#997).
  **Upgrade:** migration 0135 adds two small indexes to `worker_launches`. On a very large
  installation, create `worker_launches_live_idx` by hand with `CONCURRENTLY` first; the
  statement is in the migration.
- The list of worker tokens reads only the tokens it shows instead of every token ever
  issued (#997).
