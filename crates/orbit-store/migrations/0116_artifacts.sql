-- #740 (ADR 0029): typed artifacts. What a run made, with a digest of exactly the
-- bytes stored and where it came from.
--
-- Three tables, because they change differently:
--   artifacts            what it is and where it came from. Never changed.
--   artifact_contents    the bytes. Never changed; removed when the artifact is
--                        revoked, so what was removed is still accounted for.
--   artifact_revocations that it was revoked, by whom and why. Only added.
CREATE TABLE artifacts (
    id            uuid PRIMARY KEY,
    -- No reference to the organization: an artifact goes with its execution, and
    -- a second way to delete it would run into the rule below.
    org_id        uuid NOT NULL,
    -- The producer. Read from the execution by the control plane, never sent.
    execution_id  uuid NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
    agent_id      uuid NOT NULL,
    team_run_id   uuid,
    step_node     text,
    step_attempt  integer,
    work_id       uuid,
    work_attempt  uuid,
    -- Its name within the execution.
    name          text NOT NULL CHECK (name ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    kind          text NOT NULL
                  CHECK (kind IN ('finding_set', 'inventory', 'report', 'plan', 'verification_result')),
    version       integer NOT NULL CHECK (version >= 1),
    digest        text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    size_bytes    integer NOT NULL CHECK (size_bytes BETWEEN 1 AND 262144),
    created_at    timestamptz NOT NULL DEFAULT now(),
    UNIQUE (execution_id, name),
    CHECK ((team_run_id IS NULL) = (step_attempt IS NULL)),
    CHECK (step_node IS NULL OR team_run_id IS NOT NULL),
    CHECK ((work_id IS NULL) = (work_attempt IS NULL))
);
CREATE INDEX artifacts_team_run_idx ON artifacts (team_run_id) WHERE team_run_id IS NOT NULL;
CREATE INDEX artifacts_work_idx ON artifacts (work_id) WHERE work_id IS NOT NULL;

CREATE TABLE artifact_contents (
    artifact_id  uuid PRIMARY KEY REFERENCES artifacts(id) ON DELETE CASCADE,
    -- Text, not jsonb: the digest is of these bytes, and jsonb would reorder them.
    content      text NOT NULL CHECK (octet_length(content) BETWEEN 1 AND 262144)
);

CREATE TABLE artifact_revocations (
    artifact_id  uuid PRIMARY KEY REFERENCES artifacts(id) ON DELETE CASCADE,
    org_id       uuid NOT NULL,
    revoked_by   uuid NOT NULL,
    reason       text NOT NULL CHECK (length(btrim(reason)) BETWEEN 1 AND 500),
    revoked_at   timestamptz NOT NULL DEFAULT now()
);

-- An artifact row goes only with its execution (and so with its organization).
CREATE FUNCTION artifacts_immutable() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF NOT EXISTS (SELECT 1 FROM executions e WHERE e.id = OLD.execution_id) THEN
            RETURN OLD;
        END IF;
        RAISE EXCEPTION 'an artifact is not deleted' USING ERRCODE = 'check_violation';
    END IF;
    RAISE EXCEPTION 'an artifact is not changed' USING ERRCODE = 'check_violation';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER artifacts_immutable
    BEFORE UPDATE OR DELETE ON artifacts
    FOR EACH ROW
    EXECUTE FUNCTION artifacts_immutable();

-- Content is never rewritten. It is removed only for an artifact that is revoked
-- or gone, and it is stored only for an artifact that is not revoked: revoked
-- content does not come back.
CREATE FUNCTION artifact_contents_guard() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        RAISE EXCEPTION 'artifact content is not changed' USING ERRCODE = 'check_violation';
    END IF;
    IF TG_OP = 'INSERT' THEN
        IF EXISTS (SELECT 1 FROM artifact_revocations r WHERE r.artifact_id = NEW.artifact_id) THEN
            RAISE EXCEPTION 'a revoked artifact holds no content' USING ERRCODE = 'check_violation';
        END IF;
        RETURN NEW;
    END IF;
    IF EXISTS (SELECT 1 FROM artifact_revocations r WHERE r.artifact_id = OLD.artifact_id)
       OR NOT EXISTS (SELECT 1 FROM artifacts a WHERE a.id = OLD.artifact_id) THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'artifact content is removed only by revoking the artifact'
        USING ERRCODE = 'check_violation';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER artifact_contents_guard
    BEFORE INSERT OR UPDATE OR DELETE ON artifact_contents
    FOR EACH ROW
    EXECUTE FUNCTION artifact_contents_guard();

CREATE FUNCTION artifact_revocations_immutable() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'DELETE'
       AND NOT EXISTS (SELECT 1 FROM artifacts a WHERE a.id = OLD.artifact_id) THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'a revocation is not changed or withdrawn' USING ERRCODE = 'check_violation';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER artifact_revocations_immutable
    BEFORE UPDATE OR DELETE ON artifact_revocations
    FOR EACH ROW
    EXECUTE FUNCTION artifact_revocations_immutable();
