-- The worker-token revocation pass (every 15 seconds) looks for tokens that are not
-- revoked yet and the launch each belongs to. Without these indexes it scanned every
-- worker token and every worker launch each time, and a single-execution worker adds
-- one of each. The first index holds only the few live tokens.
CREATE INDEX IF NOT EXISTS worker_tokens_unrevoked_idx
    ON worker_tokens (id)
    WHERE revoked_at IS NULL;

-- Also serves the foreign key: deleting a token (with its profile) clears
-- worker_launches.worker_token_id, which otherwise scanned all launches per token.
CREATE INDEX IF NOT EXISTS worker_launches_worker_token_idx
    ON worker_launches (worker_token_id);
