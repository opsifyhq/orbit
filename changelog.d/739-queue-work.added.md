- Items of a team's queue have a record in the work ledger (#739). `GET
  /api/v1/work` lists them beside other work, with their attempts (the team runs)
  and transitions; the record follows the queue within five seconds. The queue
  runs its items exactly as before and none of its rows change. Cancel, reconcile
  and reopen under `/api/v1/work` are refused for such a record (409): steer the
  item in its queue. Items that ended more than an hour before the upgrade get no
  record. Migration `0110` adds `work_items.queue_item_id` and three partial
  indexes on `team_queue_items`; no column or row of that table changes.
  Upgrade every API replica before steering work under `/api/v1/work`: an older
  replica does not refuse those controls for queue work. See ADR 0026.
