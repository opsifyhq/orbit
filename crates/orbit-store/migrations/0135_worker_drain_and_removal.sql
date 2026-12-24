-- A worker whose image is being updated takes no new runs and finishes the ones it has.
-- The mark is renewed while the update waits and lapses by itself.
ALTER TABLE worker_tokens ADD COLUMN draining_at timestamptz;

-- When to (again) remove the container, Job or Deployment of an ended launch. Null once it
-- is gone. A failed removal is tried later, so it is not lost and does not hold up others.
ALTER TABLE worker_launches ADD COLUMN removal_due_at timestamptz;

-- The rule until now: a failed launch with a working token still has a workload.
UPDATE worker_launches l SET removal_due_at = now()
FROM worker_tokens t
WHERE t.id = l.worker_token_id
  AND t.revoked_at IS NULL
  AND l.status = 'failed'
  AND l.archived_at IS NULL;

-- Live launches are counted under an installation-wide lock on every launch, and read
-- every 15 seconds; without an index both read every launch ever made. The queries name the
-- same literal statuses so the planner can match the predicate.
-- Plain CREATE INDEX (see 0051): on a very large install, create it by hand with
-- CONCURRENTLY before upgrading.
CREATE INDEX IF NOT EXISTS worker_launches_live_idx
    ON worker_launches (created_at, id)
    WHERE archived_at IS NULL AND status IN ('pending', 'starting', 'running');
CREATE INDEX IF NOT EXISTS worker_launches_removal_due_idx
    ON worker_launches (removal_due_at) WHERE removal_due_at IS NOT NULL;
