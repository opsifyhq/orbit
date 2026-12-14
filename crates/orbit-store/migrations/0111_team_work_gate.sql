-- A team run that carries a work contract (ADR 0026) is advanced only by an API
-- that applies the contract to every step. Replicas take turns advancing a run
-- with `advance_claimed_at`: a run with a contract is written with that column far
-- in the future, in the INSERT, so a replica from before this change never gets
-- its turn. Replicas that know the contract take turns on this column instead.
ALTER TABLE team_runs ADD COLUMN work_advance_claimed_at timestamptz;
