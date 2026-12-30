-- An operator pause preserves the checkpoint and lease. Remember the resume
-- separately so subsequent lease renewals cannot hide an interruption and
-- so the last real read failure remains available for diagnosis.
ALTER TABLE intake_sources ADD COLUMN resumed_at timestamptz;
CREATE FUNCTION record_intake_resume() RETURNS trigger AS $$
BEGIN
    NEW.resumed_at := clock_timestamp();
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER intake_resume
    BEFORE UPDATE OF paused_at ON intake_sources
    FOR EACH ROW WHEN (OLD.paused_at IS NOT NULL AND NEW.paused_at IS NULL)
    EXECUTE FUNCTION record_intake_resume();
