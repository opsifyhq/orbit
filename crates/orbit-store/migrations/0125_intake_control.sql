-- What an operator may change about a source (#743): pause it, and give it another
-- configuration without losing its place unseen.
ALTER TABLE intake_sources
    -- The version of the configuration: the descriptor, who reads, where reading starts.
    ADD COLUMN version bigint NOT NULL DEFAULT 1 CHECK (version >= 1),
    ADD COLUMN paused_at timestamptz,
    ADD COLUMN pause_reason text,
    -- The last batch or delivery that was stored, and the last time a reader said that
    -- it had read everything there was. Both null until the first one.
    ADD COLUMN last_admitted_at timestamptz,
    ADD COLUMN caught_up_at timestamptz,
    ADD CONSTRAINT intake_sources_pause_check
        CHECK ((paused_at IS NULL) = (pause_reason IS NULL));

-- A paused source stores no batch of a reader, whoever writes the row: an API replica
-- that does not know of pauses fails here, and its reader tries again.
CREATE OR REPLACE FUNCTION intake_sources_guard() RETURNS trigger AS $$
BEGIN
    IF NEW.generation < OLD.generation OR NEW.sequence < OLD.sequence
        OR NEW.version < OLD.version THEN
        RAISE EXCEPTION 'the fence, the sequence and the version of a source only grow (%)', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;
    IF NEW.sequence > OLD.sequence AND NEW.paused_at IS NOT NULL THEN
        RAISE EXCEPTION 'the source is paused (%)', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
