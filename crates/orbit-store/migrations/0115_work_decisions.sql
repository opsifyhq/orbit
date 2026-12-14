-- #741 (ADR 0028): whether an attempt met its work contract, decided once from
-- records and kept. One row for an attempt, written in the transaction that ends
-- the attempt. The decision carries the facts it read, so it can be decided again
-- and compared; the stored row is the one that counts.
CREATE TABLE work_decisions (
    work_id      uuid NOT NULL REFERENCES work_items(id) ON DELETE CASCADE,
    attempt_seq  integer NOT NULL,
    org_id       uuid NOT NULL,
    version      smallint NOT NULL,
    outcome      text NOT NULL
                 CHECK (outcome IN ('completed', 'not_completed', 'uncertain', 'unsupported')),
    reason       text NOT NULL,
    -- The evaluators the decision used, each with its version in the name.
    evaluators   text[] NOT NULL,
    -- `orbit_contracts::work_decision::Decision`.
    decision     jsonb NOT NULL,
    -- The work contract the attempt ran under, as its run carried it.
    contract     jsonb NOT NULL,
    decided_at   timestamptz NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (work_id, attempt_seq)
);
CREATE INDEX work_decisions_org_idx ON work_decisions (org_id, decided_at);

-- History: a decision is never rewritten and never taken away. It goes only with
-- the work it belongs to (an organization that is deleted).
CREATE FUNCTION work_decisions_immutable() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF NOT EXISTS (SELECT 1 FROM work_items w WHERE w.id = OLD.work_id) THEN
            RETURN OLD;
        END IF;
        RAISE EXCEPTION 'a work decision is not deleted' USING ERRCODE = 'check_violation';
    END IF;
    RAISE EXCEPTION 'a work decision is not changed' USING ERRCODE = 'check_violation';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER work_decisions_immutable
    BEFORE UPDATE OR DELETE ON work_decisions
    FOR EACH ROW
    EXECUTE FUNCTION work_decisions_immutable();
