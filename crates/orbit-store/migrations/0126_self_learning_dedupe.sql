-- Expire pending self-learning proposals whose resource has already moved past the
-- base version they were generated against (historical backlog / repeated analysis).
WITH stale AS (
    SELECT s.id
    FROM self_learning_proposals s
    LEFT JOIN agents a ON s.resource_type = 'agent' AND a.id = s.resource_id
    LEFT JOIN skills k ON s.resource_type = 'skill' AND k.id = s.resource_id
    WHERE s.status = 'proposed'
      AND (
          (s.resource_type = 'agent' AND a.current_version IS NOT NULL AND a.current_version <> s.base_version)
          OR (s.resource_type = 'skill' AND k.version IS NOT NULL AND k.version <> s.base_version)
      )
)
UPDATE self_learning_proposals s
SET status = 'expired', updated_at = now()
FROM stale
WHERE s.id = stale.id;

-- Collapse duplicate pending self-learning proposals that were created for the same
-- resource and base version (for example a historical execution backlog on enable).
WITH ranked AS (
    SELECT id,
           row_number() OVER (
               PARTITION BY org_id, resource_type, resource_id, base_version
               ORDER BY created_at DESC, id DESC
           ) AS rn
    FROM self_learning_proposals
    WHERE status = 'proposed'
)
UPDATE self_learning_proposals s
SET status = 'expired', updated_at = now()
FROM ranked r
WHERE s.id = r.id AND r.rn > 1;

-- Supersede their linked pending change proposals so the Changes queue also stays clean.
UPDATE change_proposals cp
SET status = 'superseded', decided_at = now(), updated_at = now(),
    decision_note = 'Superseded duplicate self-learning proposal'
WHERE cp.status = 'pending'
  AND cp.id IN (
      SELECT change_proposal_id FROM self_learning_proposals
      WHERE status = 'expired' AND change_proposal_id IS NOT NULL
  );

-- At most one open self-learning proposal per resource version, and at most one
-- proposal per source execution and resource.
CREATE UNIQUE INDEX IF NOT EXISTS self_learning_proposals_open_version_uidx
    ON self_learning_proposals (org_id, resource_type, resource_id, base_version)
    WHERE status = 'proposed';
CREATE UNIQUE INDEX IF NOT EXISTS self_learning_proposals_execution_resource_uidx
    ON self_learning_proposals (source_execution_id, resource_type, resource_id)
    WHERE source_execution_id IS NOT NULL;
