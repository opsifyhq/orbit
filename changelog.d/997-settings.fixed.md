- `ORBIT_DB_AUTO_MIGRATE`, `ORBIT_SEED_DEMO` and `ORBIT_SEED_WORKER_PROFILE` accept
  `True`, `on` and the like. These were read as `false`, so an API could run on a database
  that was not migrated (#997). **Upgrade:** any other value, also an empty one, now stops
  the start with a message; it was read as `false` before.
- `/metrics` of a freshly started API no longer shows
  `orbit_scheduler_triggers_skipped_total` without a `reason`; that series disappeared after
  the first skip (#997).
