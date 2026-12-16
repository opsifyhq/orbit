-- #740 (ADR 0029): retention by age. The content of an old artifact can be removed
-- without revoking it. What was removed, and when, stays accounted for, as it does for
-- a revocation; the artifact's own row is never changed.
CREATE TABLE artifact_expirations (
    artifact_id  uuid PRIMARY KEY REFERENCES artifacts(id) ON DELETE CASCADE,
    expired_at   timestamptz NOT NULL DEFAULT now()
);

-- What the retention loop looks for: content by the age of its artifact.
CREATE INDEX artifacts_created_idx ON artifacts (created_at);

-- As in 0116, with one more reason to hold no content.
CREATE OR REPLACE FUNCTION artifact_contents_guard() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        RAISE EXCEPTION 'artifact content is not changed' USING ERRCODE = 'check_violation';
    END IF;
    IF TG_OP = 'INSERT' THEN
        IF EXISTS (SELECT 1 FROM artifact_revocations r WHERE r.artifact_id = NEW.artifact_id) THEN
            RAISE EXCEPTION 'a revoked artifact holds no content' USING ERRCODE = 'check_violation';
        END IF;
        IF EXISTS (SELECT 1 FROM artifact_expirations x WHERE x.artifact_id = NEW.artifact_id) THEN
            RAISE EXCEPTION 'an expired artifact holds no content' USING ERRCODE = 'check_violation';
        END IF;
        RETURN NEW;
    END IF;
    IF EXISTS (SELECT 1 FROM artifact_revocations r WHERE r.artifact_id = OLD.artifact_id)
       OR EXISTS (SELECT 1 FROM artifact_expirations x WHERE x.artifact_id = OLD.artifact_id)
       OR NOT EXISTS (SELECT 1 FROM artifacts a WHERE a.id = OLD.artifact_id) THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'artifact content is removed only by revoking or expiring the artifact'
        USING ERRCODE = 'check_violation';
END;
$$ LANGUAGE plpgsql;

CREATE FUNCTION artifact_expirations_immutable() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'DELETE'
       AND NOT EXISTS (SELECT 1 FROM artifacts a WHERE a.id = OLD.artifact_id) THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'an expiration is not changed or withdrawn' USING ERRCODE = 'check_violation';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER artifact_expirations_immutable
    BEFORE UPDATE OR DELETE ON artifact_expirations
    FOR EACH ROW
    EXECUTE FUNCTION artifact_expirations_immutable();
