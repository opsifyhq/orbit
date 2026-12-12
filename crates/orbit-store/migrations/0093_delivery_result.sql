-- #658: the delivery result of a team run, decided once from control-plane records
-- (ADR 0019). `team_runs.status` keeps how the run itself ended. Runs without a
-- completion snapshot (legacy, GitLab, direct starts) keep NULL.
ALTER TABLE team_runs ADD COLUMN delivery jsonb;
-- The same result on the queue item, for the last attempt that ran.
ALTER TABLE team_queue_items ADD COLUMN delivery text;
ALTER TABLE team_queue_items ADD COLUMN next_action text;
-- The reconciler looks for pending results on every tick.
CREATE INDEX team_runs_pending_delivery ON team_runs (updated_at)
    WHERE delivery->>'result' = 'pending';
-- Short lease taken while one caller applies a run's outcome.
ALTER TABLE team_runs ADD COLUMN outcome_claimed_at timestamptz;
