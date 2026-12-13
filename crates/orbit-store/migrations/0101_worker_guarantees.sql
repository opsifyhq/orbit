-- #703: what a worker must have declared before it is handed an attempt, and what
-- the worker that took it had declared (ADR 0020).
--
-- `required_guarantees` is copied from the team run's frozen input when the
-- execution is created, as `host:guarantee` entries. Empty for work without a
-- completion policy and for every execution created before this migration: those
-- are dispatched as before.
ALTER TABLE executions
    ADD COLUMN required_guarantees text[] NOT NULL DEFAULT '{}',
    ADD COLUMN worker_guarantees jsonb;

-- The worker's own declaration and what it found when it looked for credentials its
-- harness could reach. NULL and empty for workers that send neither.
ALTER TABLE worker_heartbeats
    ADD COLUMN guarantees jsonb,
    ADD COLUMN isolation jsonb NOT NULL DEFAULT '[]'::jsonb;
