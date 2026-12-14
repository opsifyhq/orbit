-- A run from a work contract (ADR 0026) may be served only by an API that narrows
-- it to the contract. Release 0.41.1 and earlier claim any queued execution and
-- know nothing of contracts, and they read no requirement written on the row
-- (`required_guarantees` came after them). So the limit is put where every release
-- has to pass it: on the row's way out of the queue.
--
-- A statement that takes such an execution out of the queue must itself write
-- `narrowing_claimed_at`. The claims of a release that narrows do. A statement of
-- an earlier release does not name the column, and its update leaves the row as it
-- was: queued, for a replica that narrows. A value left by an earlier claim does
-- not count; the statement has to write a new one.
ALTER TABLE executions ADD COLUMN narrowing_claimed_at timestamptz;

CREATE FUNCTION executions_work_contract_gate() RETURNS trigger AS $$
BEGIN
    IF OLD.status = 'queued'
       -- Staying queued or ending (cancelled, failed, timed out) is not being
       -- served. Every other status is, including one a later release may add.
       AND NEW.status NOT IN ('queued', 'succeeded', 'failed', 'timed_out', 'cancelled', 'rejected')
       AND jsonb_exists(OLD.input, 'workContract')
       AND (NEW.narrowing_claimed_at IS NULL
            OR NEW.narrowing_claimed_at IS NOT DISTINCT FROM OLD.narrowing_claimed_at)
    THEN
        RETURN NULL;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER executions_work_contract_gate
    BEFORE UPDATE OF status ON executions
    FOR EACH ROW
    EXECUTE FUNCTION executions_work_contract_gate();
