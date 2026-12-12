-- #659: what a reviewer is shown of a proposed Git change. Kept apart from the approval:
-- the approval names object IDs only, and this row can hold repository content. One row
-- per proposal digest and execution, written once by the worker that holds the objects.
CREATE TABLE approval_review_evidence (
    execution_id uuid NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
    digest text NOT NULL,
    dispatched_at timestamptz NOT NULL,
    evidence jsonb NOT NULL,
    captured_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (execution_id, digest)
);

-- A reviewer's own words. `comment` of a GitHub change approval is the confirmation of the
-- reviewed object and cannot carry them.
ALTER TABLE approvals ADD COLUMN review_note text;
