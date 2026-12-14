-- #610: a workflow step hands a small typed object to the steps after it.
--
-- The object is part of the step's report through the broker: one statement stores
-- the label and the object, or neither. It is checked against the step's
-- `outputSchema` by `orbit-api` before it is stored; the checks here are a backstop
-- for the two things the store can know on its own.
--
--   reported_data  the object of the first accepted call of `report_outcome`, for a
--                  step that declares a schema. NULL for every other step and for
--                  steps that reported before this migration.
ALTER TABLE team_steps
    ADD COLUMN IF NOT EXISTS reported_data jsonb;

ALTER TABLE team_steps
    ADD CONSTRAINT team_steps_reported_data_with_report
        CHECK (reported_data IS NULL OR reported_outcome IS NOT NULL),
    ADD CONSTRAINT team_steps_reported_data_small_object
        CHECK (reported_data IS NULL
            OR (jsonb_typeof(reported_data) = 'object'
                AND octet_length(reported_data::text) <= 16384));
