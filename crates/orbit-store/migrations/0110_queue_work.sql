-- Work a team's queue runs (#739, ADR 0026). The queue keeps running its items; the
-- ledger keeps a record of each beside it. This column says so: work that names a
-- queue item is never claimed, followed or recovered by the ledger's own
-- dispatcher. No column and no row of `team_queue_items` changes.
--
-- No foreign key: the record outlives the item it was about.
ALTER TABLE work_items
    ADD COLUMN queue_item_id uuid,
    ADD CONSTRAINT work_items_queue_or_ledger
        CHECK (queue_item_id IS NULL OR (responsibility_id IS NULL AND request IS NULL));

CREATE UNIQUE INDEX work_items_queue_item_idx
    ON work_items (queue_item_id) WHERE queue_item_id IS NOT NULL;
-- What the pass that keeps the records in step reads: the records still open.
CREATE INDEX work_items_queue_open_idx
    ON work_items (queue_item_id) WHERE queue_item_id IS NOT NULL AND state <> 'settled';
-- Records that ended as failed or cancelled: their item can be started again.
CREATE INDEX work_items_queue_again_idx
    ON work_items (queue_item_id)
    WHERE queue_item_id IS NOT NULL AND outcome IN ('failed', 'cancelled');

-- What the pass reads of the queue, so that it does not read the queue's history:
-- the items that wait, the items that are held and the items that ended lately.
-- None of these predicates follows from
-- `status = 'running'`, so the planner cannot pick these for the queue's own
-- statements over running items (migration 0065, and its plan test).
CREATE INDEX team_queue_items_pending_idx
    ON team_queue_items (id) WHERE status = 'pending';
CREATE INDEX team_queue_items_held_idx
    ON team_queue_items (id) WHERE recovery_hold IS NOT NULL;
CREATE INDEX team_queue_items_ended_idx
    ON team_queue_items (updated_at) WHERE status IN ('succeeded', 'failed', 'cancelled');
