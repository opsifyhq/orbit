-- Restarting a continuous runtime in place, and what its shown phase is read from (#88).
--
-- `restarted_at`: when an operator last restarted the runtime. `last_launch_at`: when
-- its latest execution was created. A runtime is shown as `starting` until an execution
-- was created after it was started or restarted. Neither column is part of the stored
-- lifecycle (`status`), which keeps its guarded transitions.
ALTER TABLE agent_runtimes
    ADD COLUMN IF NOT EXISTS restarted_at timestamptz,
    ADD COLUMN IF NOT EXISTS last_launch_at timestamptz;

-- Runtimes that already launched an execution did so no later than their last update.
UPDATE agent_runtimes
SET last_launch_at = updated_at
WHERE last_execution_id IS NOT NULL AND last_launch_at IS NULL;
