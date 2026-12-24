-- #989: how many runs a worker takes at once (ORBIT_WORKER_CONCURRENCY), as it reports with
-- its heartbeat. NULL for a worker that does not say.
ALTER TABLE worker_heartbeats
    ADD COLUMN IF NOT EXISTS capacity integer CHECK (capacity > 0);
