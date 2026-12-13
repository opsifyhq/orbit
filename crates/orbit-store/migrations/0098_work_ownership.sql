-- One owner per source issue across connections, and the release of a claim (#700).
-- 0096 and 0097 are taken by #696 and #698.
--
-- `owner_key` is `WorkItemRef::ownership_key`: organization, code host instance, the
-- repository's stable id and the issue. It does not change with the connection, the
-- credential or the repository's name. Items stored before this migration have none
-- and stay under the per-connection index of 0091 until they finish.
ALTER TABLE team_queue_items
    ADD COLUMN IF NOT EXISTS owner_key text,
    -- Giving up the claim label of an item cancelled before it ran: `pending` (still
    -- to do), `released` (the label is off, or was never on) or `kept` (the label
    -- stays and an operator decides).
    ADD COLUMN IF NOT EXISTS release_state text
        CHECK (release_state IN ('pending', 'released', 'kept')),
    -- The claim label on the issue is this item's: its write was confirmed (by the
    -- dispatcher or by an operator), and neither a release nor a run has taken the
    -- label over since. Only such a label is removed when the item is cancelled.
    -- Items claimed before this migration start at false and keep their label.
    ADD COLUMN IF NOT EXISTS claim_held boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS release_attempts integer NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS release_next_at timestamptz,
    ADD COLUMN IF NOT EXISTS release_error text;

CREATE UNIQUE INDEX IF NOT EXISTS team_queue_items_work_owner
    ON team_queue_items (owner_key)
    WHERE owner_key IS NOT NULL AND claim_state IS NOT NULL
      AND status IN ('pending', 'running', 'failed');

CREATE INDEX IF NOT EXISTS team_queue_items_release_due
    ON team_queue_items (team_id, release_next_at)
    WHERE release_state = 'pending';
