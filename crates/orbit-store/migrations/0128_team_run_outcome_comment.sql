-- A team run without a delivery policy posts its completion comment once. When the
-- label writes after it fail, the outcome is applied again; the time the comment was
-- posted is kept so that the retry writes only the labels.
ALTER TABLE team_runs ADD COLUMN outcome_comment_posted_at timestamptz;
