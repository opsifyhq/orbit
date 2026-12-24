-- #989: what a run's connector calls were aimed at ("acme/app #42"), so the Executions
-- search finds the run by it. Filled as calls are recorded; empty for earlier runs.
ALTER TABLE executions
    ADD COLUMN IF NOT EXISTS action_targets text[] NOT NULL DEFAULT '{}';
