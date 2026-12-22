-- #966: say what waits, what was refused, and who paused a schedule.

-- A notification may announce an approval that waits. Its delivery is about the approval,
-- not about the run's end, so the run's own delivery is not taken by it.
ALTER TABLE output_deliveries
    ADD COLUMN IF NOT EXISTS approval_id uuid REFERENCES approvals(id) ON DELETE CASCADE;

CREATE UNIQUE INDEX IF NOT EXISTS output_deliveries_approval_unique
    ON output_deliveries (output_id, approval_id)
    WHERE approval_id IS NOT NULL;

ALTER TABLE output_deliveries DROP CONSTRAINT IF EXISTS output_deliveries_target_check;
ALTER TABLE output_deliveries
    ADD CONSTRAINT output_deliveries_target_check
    CHECK ((execution_id IS NOT NULL)::int + (team_run_id IS NOT NULL)::int
           + (approval_id IS NOT NULL)::int = 1);

-- Set when a run ends: an action it asked for was refused, rejected or not answered in
-- time. The run can still succeed, and its status alone does not say so. Older runs keep
-- false: they are not examined again.
ALTER TABLE executions
    ADD COLUMN IF NOT EXISTS action_not_done boolean NOT NULL DEFAULT false;

-- A person paused this trigger. Saving its agent or team enables triggers again after
-- repeated failures; a pause somebody chose must survive that.
ALTER TABLE triggers
    ADD COLUMN IF NOT EXISTS paused_by_person boolean NOT NULL DEFAULT false;
