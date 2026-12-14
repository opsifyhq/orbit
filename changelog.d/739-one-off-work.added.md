- A task can be asked for once, without a standing responsibility (#739):
  `POST /api/v1/work` with a key and a task request. The request is frozen with the
  work, the same key and request is the same work, and what the requester may do is
  checked again when an attempt starts. `GET /api/v1/work` and `/api/v1/work/{id}`
  show work whatever started it, with `cancel`, `reconcile` and `reopen` beside
  them. This build takes one kind of task: a report by one agent whose evidence is
  a delivered output. Migration 0107 adds two nullable columns to `work_items`.
