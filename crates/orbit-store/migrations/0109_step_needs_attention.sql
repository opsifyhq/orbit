-- #610: a workflow step that cannot be routed waits for a person.
--
-- `team_steps.status` gains two values (the column has no CHECK, as before):
--
--   needs_attention  the step's execution succeeded without the outcome, or the data,
--                    the workflow needs to go on, and no line handles its failure.
--                    The run waits. A person chooses the outcome or has the step run
--                    again; after a bounded wait the step fails as it used to.
--   retried          a parked step a person had run again. It is history: the next
--                    run of the same workflow step is a new row.
--
-- `reported_via` gains `operator`: the outcome was chosen by a person, with an audit
-- row. It is not the agent's report and it carries no data.
ALTER TABLE team_steps
    DROP CONSTRAINT team_steps_reported_via_check;
ALTER TABLE team_steps
    ADD CONSTRAINT team_steps_reported_via_check
        CHECK (reported_via IS NULL OR reported_via IN ('tool', 'text', 'operator'));

CREATE INDEX IF NOT EXISTS team_steps_needs_attention
    ON team_steps (run_id) WHERE status = 'needs_attention';
