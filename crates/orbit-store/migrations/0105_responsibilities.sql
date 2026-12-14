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
    -- The cadence of the current version (`{"cron", "timezone"}`), when it has one,
    -- and the next time it is due. Kept here and not in `triggers`: a row there is
    -- an ordinary schedule to every release before this one, and such a release,
    -- still running beside this one during an upgrade, would start it as an
    -- ordinary run with everything its agent may do.
    cadence         jsonb,
    next_occurrence_at timestamptz,
    created_by      uuid,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    retired_at      timestamptz,
    CHECK ((state = 'retired') = (retired_at IS NOT NULL)),
    -- Only an active responsibility with a cadence has a next time. No statement,
    -- present or future, can make a paused or retired one due.
    CONSTRAINT responsibilities_due_only_when_active
        CHECK (next_occurrence_at IS NULL OR (state = 'active' AND cadence IS NOT NULL))
);
CREATE INDEX responsibilities_due_idx
    ON responsibilities (next_occurrence_at) WHERE next_occurrence_at IS NOT NULL;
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

-- One row per time a responsibility was due, with the version that was current
-- when the time was claimed. `outcome IS NULL` waits for the dispatcher.
CREATE TABLE responsibility_occurrences (
    responsibility_id uuid NOT NULL,
    scheduled_at      timestamptz NOT NULL,
    org_id            uuid NOT NULL,
    version           integer NOT NULL,
    outcome           text CHECK (outcome IN ('started', 'skipped', 'failed')),
    reason            text,
    run_id            uuid,
    created_at        timestamptz NOT NULL DEFAULT now(),
    finished_at       timestamptz,
    PRIMARY KEY (responsibility_id, scheduled_at),
    FOREIGN KEY (responsibility_id, version)
        REFERENCES responsibility_versions (responsibility_id, version) ON DELETE CASCADE,
    CHECK ((outcome IS NULL) = (finished_at IS NULL))
);
CREATE INDEX responsibility_occurrences_waiting_idx
    ON responsibility_occurrences (scheduled_at) WHERE outcome IS NULL;
