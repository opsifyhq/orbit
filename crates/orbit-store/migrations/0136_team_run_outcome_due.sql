-- #997: a run that ended and whose outcome (queue item, source issue, delivery result) is
-- not settled yet. Set in the statement that ends the run, so a restart loses nothing, and
-- moved to now by every try, so runs that keep failing go behind the ones that wait.
-- An older API leaves it empty and settles its own runs, as before.
ALTER TABLE team_runs ADD COLUMN IF NOT EXISTS outcome_due_at timestamptz;
CREATE INDEX IF NOT EXISTS team_runs_outcome_due ON team_runs (outcome_due_at)
    WHERE outcome_due_at IS NOT NULL;

-- Successful runs of assigned work were stored as "not delivered", with a verification that
-- could not read them. Their work decides that, so the run claims nothing.
UPDATE team_runs SET delivery = NULL
WHERE delivery IS NOT NULL AND idempotency_key LIKE 'work:%' AND jsonb_exists(input, 'workContract');
DELETE FROM github_delivery_verifications v USING team_runs r
WHERE v.team_run_id = r.id AND v.status = 'unsupported'
  AND r.idempotency_key LIKE 'work:%' AND jsonb_exists(r.input, 'workContract');
