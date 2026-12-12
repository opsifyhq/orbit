-- #662: progress of showing a finished run's outcome on its source issue, one row per
-- run and operation. Separate from the delivery result and from the queue item, so a
-- comment or label that could not be written is retried and reported on its own.
CREATE TABLE team_issue_sync (
    team_run_id uuid NOT NULL REFERENCES team_runs(id) ON DELETE CASCADE,
    operation text NOT NULL CHECK (operation IN ('comment', 'labels')),
    org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    team_id uuid NOT NULL,
    queue_item_id uuid NOT NULL,
    repository text NOT NULL,
    issue bigint NOT NULL,
    outcome text NOT NULL CHECK (outcome IN ('done', 'failed', 'retry', 'cancelled')),
    state text NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'synchronized', 'failed', 'needs_review')),
    -- What to write: the comment body with its marker, or the labels to add and remove.
    marker uuid NOT NULL,
    body text,
    add_labels text[] NOT NULL DEFAULT '{}',
    remove_labels text[] NOT NULL DEFAULT '{}',
    attempts integer NOT NULL DEFAULT 0,
    -- Set before a write request is sent and cleared by a definite answer. Still set
    -- when retries run out means the write may or may not have happened.
    write_sent_at timestamptz,
    last_attempt_at timestamptz,
    next_attempt_at timestamptz DEFAULT now(),
    reason text,
    remote_id bigint,
    claim uuid,
    claimed_until timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (team_run_id, operation)
);
CREATE INDEX team_issue_sync_due ON team_issue_sync (next_attempt_at) WHERE state = 'pending';
-- The state that most needs attention, mirrored for the queue list.
ALTER TABLE team_queue_items ADD COLUMN sync_state text;
