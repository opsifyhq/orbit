-- #663: a queue item whose last attempt wrote to GitHub without completing is held
-- until an operator resolves that attempt. Every statement that starts or requeues
-- work checks the hold, so no route can start a blind second attempt.
ALTER TABLE team_queue_items ADD COLUMN recovery_hold text
    CHECK (recovery_hold IN ('write_attempted', 'write_unconfirmed'));
-- The run the hold is about. Retry and requeue clear team_run_id; this stays.
ALTER TABLE team_queue_items ADD COLUMN held_run_id uuid;
-- How the last held attempt was resolved, for the queue list.
ALTER TABLE team_queue_items ADD COLUMN resolution text
    CHECK (resolution IN ('reconciled', 'absence'));

-- One resolution per run: the second operator gets a conflict. The verification it
-- rests on is copied, so later reads of GitHub cannot change what was decided.
CREATE TABLE team_run_resolutions (
    team_run_id uuid PRIMARY KEY REFERENCES team_runs(id) ON DELETE CASCADE,
    org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    team_id uuid NOT NULL,
    queue_item_id uuid,
    kind text NOT NULL CHECK (kind IN ('reconciled', 'absence')),
    actor_user_id uuid,
    reason text NOT NULL CHECK (length(btrim(reason)) > 0),
    verification jsonb NOT NULL,
    outcome jsonb NOT NULL DEFAULT '{}',
    -- An absence resolution allows one new start. Set when that start happens.
    consumed_at timestamptz,
    consumed_by_run_id uuid,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX team_run_resolutions_item ON team_run_resolutions (queue_item_id);
