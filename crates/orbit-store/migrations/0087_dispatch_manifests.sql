CREATE TABLE dispatch_manifests (
    execution_id uuid NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
    dispatched_at timestamptz NOT NULL,
    captured_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    manifest jsonb NOT NULL CHECK (jsonb_typeof(manifest) = 'object'),
    PRIMARY KEY (execution_id, dispatched_at)
);

CREATE FUNCTION reject_dispatch_manifest_update() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Dispatch manifests cannot be updated';
END;
$$;
CREATE TRIGGER dispatch_manifest_immutable BEFORE UPDATE ON dispatch_manifests
    FOR EACH ROW EXECUTE FUNCTION reject_dispatch_manifest_update();
