-- Work a team's queue runs (#739, ADR 0026). The queue keeps running its items; the
-- ledger keeps a record of each beside it. This column says so: work that names a
-- queue item is never claimed, followed or recovered by the ledger's own
-- dispatcher. Nothing in `team_queue_items` changes.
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

-- The same pass reads the queue's open items and the items that changed lately.
-- Indexes only: no column and no row of `team_queue_items` changes.
CREATE INDEX team_queue_items_open_idx
    ON team_queue_items (updated_at)
    WHERE status IN ('pending', 'running') OR recovery_hold IS NOT NULL;
CREATE INDEX team_queue_items_updated_idx ON team_queue_items (updated_at);
