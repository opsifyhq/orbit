-- A client-supplied key makes starting a team run safe to retry (#425): a repeated key
-- returns the run created by the first request instead of starting a second one.
ALTER TABLE team_runs ADD COLUMN IF NOT EXISTS idempotency_key TEXT;

CREATE UNIQUE INDEX IF NOT EXISTS team_runs_org_idempotency_key_idx
    ON team_runs (org_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;
