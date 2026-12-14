-- Owned responsibilities (#738, ADR 0025): a standing duty with an owner, and the
-- version each occurrence froze.
--
-- No credential and no address is stored here. A version's `spec` names agents,
-- teams, resources and connections by id; secrets stay in connections.

CREATE TABLE responsibilities (
    id              uuid PRIMARY KEY,
    org_id          uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    name            text NOT NULL,
    state           text NOT NULL DEFAULT 'active'
                    CHECK (state IN ('active', 'paused', 'retired')),
    current_version integer NOT NULL DEFAULT 1 CHECK (current_version >= 1),
    -- The owner of the current version. No foreign key: the history of a duty
    -- outlives the account that answered for it.
    owner_user_id   uuid NOT NULL,
    -- The schedule that carries its cadence, when it has one.
    trigger_id      uuid,
    created_by      uuid,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    retired_at      timestamptz,
    CHECK ((state = 'retired') = (retired_at IS NOT NULL))
);
-- A name is unique among the duties that are not retired.
CREATE UNIQUE INDEX responsibilities_name_idx
    ON responsibilities (org_id, lower(name)) WHERE state <> 'retired';
CREATE INDEX responsibilities_org_idx ON responsibilities (org_id, created_at DESC);

-- One row per version, never changed. Removed only with its organization.
CREATE TABLE responsibility_versions (
    responsibility_id uuid NOT NULL REFERENCES responsibilities(id) ON DELETE CASCADE,
    version           integer NOT NULL CHECK (version >= 1),
    org_id            uuid NOT NULL,
    spec              jsonb NOT NULL,
    digest            text NOT NULL,
    created_by        uuid,
    created_at        timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (responsibility_id, version)
);

-- A version is history: no statement may rewrite it.
CREATE FUNCTION responsibility_versions_immutable() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'a responsibility version is never changed (%, version %)',
        OLD.responsibility_id, OLD.version
        USING ERRCODE = 'check_violation';
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER responsibility_versions_immutable_trg
    BEFORE UPDATE ON responsibility_versions
    FOR EACH ROW EXECUTE FUNCTION responsibility_versions_immutable();

-- Retired is final, and the current version only grows. Enforced here so that no
-- code path, present or future, restarts a retired duty by writing a column.
CREATE FUNCTION responsibilities_guard() RETURNS trigger AS $$
BEGIN
    IF OLD.state = 'retired' AND NEW.state <> 'retired' THEN
        RAISE EXCEPTION 'a retired responsibility cannot be restarted (%)', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;
    IF NEW.current_version < OLD.current_version THEN
        RAISE EXCEPTION 'the current version of a responsibility only grows (%)', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER responsibilities_guard_trg
    BEFORE UPDATE ON responsibilities
    FOR EACH ROW EXECUTE FUNCTION responsibilities_guard();

-- The schedule of a responsibility is an ordinary schedule trigger that names it.
-- The scheduler claims it only while the responsibility is active.
ALTER TABLE triggers
    ADD COLUMN responsibility_id uuid REFERENCES responsibilities(id) ON DELETE CASCADE;
CREATE UNIQUE INDEX triggers_responsibility_idx
    ON triggers (responsibility_id) WHERE responsibility_id IS NOT NULL;

-- The version an occurrence froze, written when the occurrence is claimed.
ALTER TABLE schedule_occurrences
    ADD COLUMN responsibility_id uuid,
    ADD COLUMN responsibility_version integer,
    ADD CONSTRAINT schedule_occurrences_responsibility_whole
        CHECK ((responsibility_id IS NULL) = (responsibility_version IS NULL));
CREATE INDEX schedule_occurrences_responsibility_idx
    ON schedule_occurrences (responsibility_id, scheduled_at DESC)
    WHERE responsibility_id IS NOT NULL;
