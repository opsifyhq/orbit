-- #658: the delivery result of a team run, decided once from control-plane records
-- (ADR 0019). `team_runs.status` keeps how the run itself ended. Runs without a
-- completion snapshot (legacy, GitLab, direct starts) keep NULL.
ALTER TABLE team_runs ADD COLUMN delivery jsonb;
-- The same result on the queue item, for the last attempt that ran.
ALTER TABLE team_queue_items ADD COLUMN delivery text;
ALTER TABLE team_queue_items ADD COLUMN next_action text;
