-- One-off work (#739, ADR 0026): work somebody asked for once has no
-- responsibility version to take its goal, evidence and limits from, so the
-- request is kept with the work, frozen as it was admitted
-- (`orbit_contracts::task_request::TaskRequest`). Ids only: no credential.
--
-- Adds two nullable columns. Existing rows keep NULL in both.

ALTER TABLE work_items
    ADD COLUMN request        jsonb,
    ADD COLUMN request_digest text,
    ADD CONSTRAINT work_items_request_has_digest
        CHECK ((request IS NULL) = (request_digest IS NULL)),
    -- Work comes from a responsibility's version or from a request, never both.
    ADD CONSTRAINT work_items_request_or_responsibility
        CHECK (request IS NULL OR responsibility_id IS NULL);
