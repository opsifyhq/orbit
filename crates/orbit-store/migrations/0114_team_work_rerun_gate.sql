-- #739: a team's run from a work contract exists only shut, and none of its steps
-- runs without the contract (ADR 0026, "A team's run from a contract").
--
-- Release 0.41.1 can copy an ended run's input, contract included, into a new run
-- (its rerun endpoint) and start that run's steps as ordinary steps. It writes the
-- run with no turn lease and its steps without the contract. Both statements are
-- refused here, for every release: the run row is not written, and a step of a run
-- that carries a contract is not written without it.

CREATE FUNCTION team_runs_work_contract_shut() RETURNS trigger AS $$
BEGIN
    IF jsonb_exists(NEW.input, 'workContract')
       AND (NEW.advance_claimed_at IS NULL
            OR NEW.advance_claimed_at < now() + interval '50 years')
    THEN
        RAISE EXCEPTION 'a team run from a work contract is written shut to releases that do not apply the contract'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER team_runs_work_contract_shut
    BEFORE INSERT ON team_runs
    FOR EACH ROW
    EXECUTE FUNCTION team_runs_work_contract_shut();

CREATE FUNCTION executions_team_work_contract() RETURNS trigger AS $$
BEGIN
    IF NEW.team_run_id IS NOT NULL
       AND NOT jsonb_exists(NEW.input, 'workContract')
       AND EXISTS (
           SELECT 1 FROM team_runs r
           WHERE r.id = NEW.team_run_id AND jsonb_exists(r.input, 'workContract'))
    THEN
        RAISE EXCEPTION 'a step of a team run from a work contract carries the contract'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER executions_team_work_contract
    BEFORE INSERT ON executions
    FOR EACH ROW
    EXECUTE FUNCTION executions_team_work_contract();
