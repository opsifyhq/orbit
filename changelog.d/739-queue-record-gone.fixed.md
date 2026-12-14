- A work record left `uncertain` by a team queue item that no longer exists (the
  item was removed, or its team deleted, while it was held) can be closed:
  `POST /api/v1/work/{id}/reconcile` is accepted for it. Before, every control was
  refused and the record stayed uncertain for good (#739).
