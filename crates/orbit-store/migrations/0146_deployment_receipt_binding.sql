-- Older writers can only confirm the content digest. Never backfill a
-- provenance claim about a delivery we did not witness.
ALTER TABLE deployment_inbox ADD COLUMN provenance_digest text
    CHECK (provenance_digest ~ '^[0-9a-f]{64}$');

CREATE FUNCTION guard_deployment_receipt_binding() RETURNS trigger AS $$
BEGIN
    IF OLD.provenance_digest IS NOT NULL AND
       NEW.provenance_digest IS DISTINCT FROM OLD.provenance_digest THEN
        RAISE EXCEPTION 'a sealed receipt cannot be rebound';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER deployment_receipt_binding_guard
    BEFORE UPDATE OF provenance_digest ON deployment_inbox
    FOR EACH ROW EXECUTE FUNCTION guard_deployment_receipt_binding();
