-- The lease of a continuous runtime's long-running harness instance (#88).
--
-- One worker at a time hosts the instance. `instance_fence` is the fencing token: it
-- grows by one with every grant and is never reset, so a worker that lost the lease
-- cannot renew or release a later holder's lease. The holder is the worker id together
-- with the worker token that authenticated it.
ALTER TABLE agent_runtimes
    ADD COLUMN IF NOT EXISTS instance_worker_id text,
    ADD COLUMN IF NOT EXISTS instance_token_id uuid,
    ADD COLUMN IF NOT EXISTS instance_fence bigint NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS instance_lease_until timestamptz,
    ADD COLUMN IF NOT EXISTS instance_state text
        CHECK (instance_state IS NULL OR instance_state IN
            ('starting', 'idle', 'busy', 'degraded', 'stopping', 'stopped', 'failed')),
    ADD COLUMN IF NOT EXISTS instance_acquired_at timestamptz;
