-- #997: a run that ended and whose outcome (queue item, source issue, delivery result) is
-- not settled yet. Set in the statement that ends the run, so a restart loses nothing, and
-- moved to now by every try, so runs that keep failing go behind the ones that wait.
-- An older API leaves it empty and settles its own runs, as before.
ALTER TABLE team_runs ADD COLUMN IF NOT EXISTS outcome_due_at timestamptz;
CREATE INDEX IF NOT EXISTS team_runs_outcome_due ON team_runs (outcome_due_at)
    WHERE outcome_due_at IS NOT NULL;
