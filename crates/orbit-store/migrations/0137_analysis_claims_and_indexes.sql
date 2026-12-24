-- A replica claims a run before it analyzes it: the claim is a row with status 'running'.
ALTER TABLE self_learning_analyses DROP CONSTRAINT IF EXISTS self_learning_analyses_status_check;
ALTER TABLE self_learning_analyses ADD CONSTRAINT self_learning_analyses_status_check
    CHECK (status IN ('running', 'skipped', 'no_signals', 'proposed', 'applied', 'failed'));

-- The dashboard asks whether a run on the mock harness ever succeeded. Most installations
-- have none, so without this index the answer costs a look at every succeeded run.
-- Plain CREATE INDEX (see 0051): on a very large install, create it by hand with
-- CONCURRENTLY before upgrading.
CREATE INDEX IF NOT EXISTS executions_mock_done_idx
    ON executions (org_id, agent_id)
    WHERE status = 'succeeded' AND harness_kind = 'mock';

-- Each of these repeats another index: the unique constraint on the same columns (an index
-- can be read backwards, so DESC adds nothing), or, for the last one,
-- executions_worker_boot_idx (0060) with the same first column and WHERE.
DROP INDEX IF EXISTS execution_events_execution_idx;
DROP INDEX IF EXISTS team_steps_run_idx;
DROP INDEX IF EXISTS agent_versions_agent_idx;
DROP INDEX IF EXISTS skill_versions_skill_idx;
DROP INDEX IF EXISTS executions_active_worker_idx;
