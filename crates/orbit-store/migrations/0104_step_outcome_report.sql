-- #610: a workflow step reports its outcome through the broker.
--
-- The report is kept beside the step's outcome, not in it: `outcome` is what routed
-- the workflow and is written when the step is settled; `reported_*` is what the
-- agent's tool call said while the step ran. A step whose execution fails after a
-- report keeps the report and gets no outcome.
--
--   reported_outcome  the label of the first accepted call of `report_outcome`
--   reported_call_id  that call's id, so the same call sent again is answered alike
--   reported_at       when it was recorded
--   reported_via      how the settled step's `outcome` was obtained: `tool` or `text`.
--                     NULL for steps without outcomes and for steps settled before
--                     this migration.
ALTER TABLE team_steps
    ADD COLUMN IF NOT EXISTS reported_outcome text,
    ADD COLUMN IF NOT EXISTS reported_call_id text,
    ADD COLUMN IF NOT EXISTS reported_at timestamptz,
    ADD COLUMN IF NOT EXISTS reported_via text;

ALTER TABLE team_steps
    ADD CONSTRAINT team_steps_reported_via_check
        CHECK (reported_via IS NULL OR reported_via IN ('tool', 'text')),
    ADD CONSTRAINT team_steps_report_is_whole
        CHECK ((reported_outcome IS NULL) = (reported_call_id IS NULL)
           AND (reported_outcome IS NULL) = (reported_at IS NULL));
