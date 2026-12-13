-- Holds and recovery for every code host, and a closure that verifies nothing (#702).
--
-- `write_unrecorded`: a write was approved and handed to a worker that recorded
-- nothing about it. `operator_closed`: an operator recorded that they dealt with the
-- attempt themselves. Neither says anything about the code host, and neither lets the
-- item start again. A closure is a resolution of kind `closed`; a later absence that
-- the code host confirms replaces it and keeps it in `outcome.closed`.
ALTER TABLE team_queue_items DROP CONSTRAINT team_queue_items_recovery_hold_check;
ALTER TABLE team_queue_items ADD CONSTRAINT team_queue_items_recovery_hold_check
    CHECK (recovery_hold IN
        ('write_attempted', 'write_unconfirmed', 'write_unrecorded', 'operator_closed'));
ALTER TABLE team_queue_items DROP CONSTRAINT team_queue_items_resolution_check;
ALTER TABLE team_queue_items ADD CONSTRAINT team_queue_items_resolution_check
    CHECK (resolution IN ('reconciled', 'absence', 'closed'));
ALTER TABLE team_run_resolutions DROP CONSTRAINT team_run_resolutions_kind_check;
ALTER TABLE team_run_resolutions ADD CONSTRAINT team_run_resolutions_kind_check
    CHECK (kind IN ('reconciled', 'absence', 'closed'));

-- Runs bound to a repository by id (version 2, GitLab today) were not held before
-- this migration. Hold the items whose last attempt has ended, wrote or was handed an
-- approved write, did not complete and was not resolved, as the rule now does when a
-- result is decided.
UPDATE team_queue_items q
SET recovery_hold = CASE
        WHEN EXISTS (
            SELECT 1 FROM bound_write_receipts w JOIN executions e ON e.id = w.execution_id
            WHERE e.team_run_id = r.id AND w.confirmation IS NULL
        ) THEN 'write_unconfirmed'
        WHEN EXISTS (
            SELECT 1 FROM approvals a JOIN executions e ON e.id = a.execution_id
            WHERE e.team_run_id = r.id AND a.status = 'approved'
              AND a.requested_action->>'connector' = 'gitlab'
              AND lower(a.requested_action->>'capability') IN ('repo.push', 'merge_requests.create')
              AND (a.requested_action ? 'consumedAt' OR NOT a.requested_action ? 'proposal')
              AND NOT EXISTS (SELECT 1 FROM bound_write_receipts w
                              WHERE w.intent->>'approvalId' = a.id::text)
        ) THEN 'write_unrecorded'
        ELSE 'write_attempted'
    END,
    held_run_id = r.id,
    resolution = NULL
FROM team_runs r
WHERE r.id = q.team_run_id
  AND r.input ? 'deliveryBinding'
  AND r.status IN ('succeeded', 'failed', 'cancelled')
  AND q.status IN ('failed', 'cancelled', 'pending')
  AND q.recovery_hold IS NULL
  AND COALESCE(r.delivery->>'result', '') <> 'completed'
  AND NOT EXISTS (SELECT 1 FROM team_run_resolutions s WHERE s.team_run_id = r.id)
  AND (
    EXISTS (
        SELECT 1 FROM bound_write_receipts w JOIN executions e ON e.id = w.execution_id
        WHERE e.team_run_id = r.id
    )
    OR EXISTS (
        SELECT 1 FROM approvals a JOIN executions e ON e.id = a.execution_id
        WHERE e.team_run_id = r.id AND a.status = 'approved'
          AND a.requested_action->>'connector' = 'gitlab'
          AND lower(a.requested_action->>'capability') IN ('repo.push', 'merge_requests.create')
          AND (a.requested_action ? 'consumedAt' OR NOT a.requested_action ? 'proposal')
          AND NOT EXISTS (SELECT 1 FROM bound_write_receipts w
                          WHERE w.intent->>'approvalId' = a.id::text)
    )
  );
