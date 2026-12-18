-- Internal recipients acknowledge an immutable report once, independently
-- of producing it. Keep no extra copy of its content.
CREATE TABLE report_acceptances (
    artifact_id uuid NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    recipient_id uuid NOT NULL,
    accepted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (artifact_id, recipient_id)
);
