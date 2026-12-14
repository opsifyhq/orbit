- Work of a responsibility can be cancelled, reconciled and reopened over HTTP
  (#739): `POST /api/v1/responsibilities/{id}/work/{workId}/cancel`,
  `/reconcile` and `/reopen`, for whoever may change the responsibility. Cancelling
  work under attempt stops its run. Uncertain work is released only by a
  reconciliation with a stated reason, and not while its last run is still going.
  Reopened work starts a new run.
