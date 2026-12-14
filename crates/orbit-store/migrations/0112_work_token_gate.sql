-- A run from a work contract (ADR 0026) that this release claimed must not be
-- served by an earlier one. Release 0.41.1 and earlier narrow nothing: asked for
-- the run's context or for a credential, they answer with the agent's own grants.
-- What every release does, since worker tokens were bound to executions (0043), is
-- refuse a call for an execution whose `worker_token_id` is not the caller's token.
--
-- So for such a run that column holds a value no token has, and the token that
-- claimed it is kept in a column an earlier release does not read. This release
-- compares against `serving_token(...)`, which gives the real one. It is done in a
-- trigger so that it holds for every statement that binds a worker to the row,
-- whichever release wrote it.
ALTER TABLE executions ADD COLUMN contract_worker_token_id uuid;

CREATE FUNCTION serving_token(worker_token uuid, contract_token uuid) RETURNS uuid AS $$
    SELECT CASE WHEN worker_token = '00000000-0000-0000-0000-000000000000'::uuid
                THEN contract_token ELSE worker_token END
$$ LANGUAGE sql IMMUTABLE;

CREATE FUNCTION executions_work_contract_token() RETURNS trigger AS $$
DECLARE
    no_token CONSTANT uuid := '00000000-0000-0000-0000-000000000000';
BEGIN
    IF NOT jsonb_exists(NEW.input, 'workContract') THEN
        RETURN NEW;
    END IF;
    IF NEW.worker_id IS NULL THEN
        -- Not held by a worker: back in the queue, or never claimed.
        NEW.worker_token_id := NULL;
        NEW.contract_worker_token_id := NULL;
    ELSE
        IF NEW.worker_token_id IS DISTINCT FROM no_token THEN
            NEW.contract_worker_token_id := NEW.worker_token_id;
        END IF;
        NEW.worker_token_id := no_token;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER executions_work_contract_token
    BEFORE UPDATE OF worker_id, worker_token_id ON executions
    FOR EACH ROW
    EXECUTE FUNCTION executions_work_contract_token();
