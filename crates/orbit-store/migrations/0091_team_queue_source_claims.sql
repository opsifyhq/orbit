-- Source claims of queue items (#661). An item the dispatcher took from a work source
-- records whether its claim at the source (the label write) is confirmed. NULL means
-- the item has no source claim to confirm: manual items and items stored before this
-- migration. 0088-0090 are taken by #655, #657 and #660.
ALTER TABLE team_queue_items
    ADD COLUMN IF NOT EXISTS claim_state text
        CHECK (claim_state IN ('claiming', 'claimed', 'ambiguous')),
    ADD COLUMN IF NOT EXISTS claim_attempts integer NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS claim_next_at timestamptz,
    ADD COLUMN IF NOT EXISTS claim_error text,
    ADD COLUMN IF NOT EXISTS source_connection_id uuid;

-- Ownership across teams: one unfinished source item per connection and issue. The
-- first team to store its intent owns the issue; a label write cannot decide this.
CREATE UNIQUE INDEX IF NOT EXISTS team_queue_items_source_owner
    ON team_queue_items (org_id, source_connection_id, external_key)
    WHERE claim_state IS NOT NULL AND status IN ('pending', 'running', 'failed');
