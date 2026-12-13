-- Version 2 check receipts (ADR 0020, #696). A receipt of a run held to a delivery
-- binding names the attempt it was produced for, and the project by the instance's
-- stable id. The report keeps its version 1 shape. Rows of version 1 runs keep all
-- three columns NULL and are not rewritten.
ALTER TABLE execution_checks
    ADD COLUMN attempt_digest text,
    ADD COLUMN repository_id bigint,
    ADD COLUMN instance text,
    ADD CONSTRAINT execution_checks_binding_check CHECK (
        (attempt_digest IS NULL AND repository_id IS NULL AND instance IS NULL)
        OR (
            attempt_digest IS NOT NULL AND repository_id IS NOT NULL AND instance IS NOT NULL
            AND attempt_digest ~ '^[0-9a-f]{64}$' AND repository_id > 0 AND instance <> ''
        )
    );
