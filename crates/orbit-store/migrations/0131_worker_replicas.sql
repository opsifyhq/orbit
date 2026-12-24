-- Fixed replica counts for long-lived Kubernetes worker setups (#947). Existing
-- profiles and launches stay at one worker.
ALTER TABLE worker_profiles
    ADD COLUMN IF NOT EXISTS replicas integer NOT NULL DEFAULT 1
    CHECK (replicas BETWEEN 1 AND 20);

ALTER TABLE worker_launches
    ADD COLUMN IF NOT EXISTS replicas integer NOT NULL DEFAULT 1
    CHECK (replicas BETWEEN 1 AND 20);
