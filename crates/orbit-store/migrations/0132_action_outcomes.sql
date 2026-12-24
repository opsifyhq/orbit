-- #989: a write whose answer was lost may have been applied. It is neither done nor "not
-- done", so a run and the approval that allowed the write say so on their own. Set when
-- the failed call is recorded. Older runs and approvals keep false and NULL: they are not
-- examined again.
ALTER TABLE executions
    ADD COLUMN IF NOT EXISTS action_unknown boolean NOT NULL DEFAULT false;

-- What became of the approved action when it failed: 'not_applied' or 'unknown'.
ALTER TABLE approvals
    ADD COLUMN IF NOT EXISTS call_outcome text
        CHECK (call_outcome IN ('not_applied', 'unknown'));
