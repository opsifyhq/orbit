-- Plain CREATE INDEX (see 0051): on a very large install, create these by hand with
-- CONCURRENTLY before upgrading.

-- Deleting an agent looks up the deliveries of each of its approvals.
CREATE INDEX IF NOT EXISTS output_deliveries_approval_idx
    ON output_deliveries (approval_id) WHERE approval_id IS NOT NULL;
-- Deleting an agent, and the preview of it, look for team steps that used it or a version.
CREATE INDEX IF NOT EXISTS team_steps_agent_idx ON team_steps (agent_id);
CREATE INDEX IF NOT EXISTS team_steps_agent_version_idx ON team_steps (agent_version_id);
-- The run list of one agent team.
CREATE INDEX IF NOT EXISTS team_runs_team_idx ON team_runs (team_id, created_at DESC, id DESC);
-- The list of decided approvals, newest decision first.
CREATE INDEX IF NOT EXISTS approvals_decided_idx
    ON approvals (org_id, decided_at DESC NULLS LAST, created_at DESC, id DESC)
    WHERE status <> 'pending';
-- The session of an A2A context. The hash bounds the key: the client chooses the text.
CREATE INDEX IF NOT EXISTS executions_a2a_context_idx
    ON executions (agent_id, md5(input->'payload'->'a2a'->>'contextId'), created_at DESC)
    WHERE session_ref IS NOT NULL AND input->'payload'->'a2a'->>'contextId' IS NOT NULL;

-- A launch that a person took out of the archive is not archived again by its age.
ALTER TABLE worker_launches ADD COLUMN IF NOT EXISTS restored_at timestamptz;

-- As on every other shared table (0027): a set cannot be made for a team or person that is
-- being deleted.
UPDATE env_mappings m SET owner_user_id = NULL
    WHERE owner_user_id IS NOT NULL
      AND NOT EXISTS (SELECT 1 FROM users u WHERE u.id = m.owner_user_id);
UPDATE env_mappings m SET owner_team_id = NULL
    WHERE owner_team_id IS NOT NULL
      AND NOT EXISTS (SELECT 1 FROM access_teams t WHERE t.id = m.owner_team_id);
ALTER TABLE env_mappings
    ADD CONSTRAINT env_mappings_owner_user_id_fkey
        FOREIGN KEY (owner_user_id) REFERENCES users(id) ON DELETE SET NULL,
    ADD CONSTRAINT env_mappings_owner_team_id_fkey
        FOREIGN KEY (owner_team_id) REFERENCES access_teams(id) ON DELETE SET NULL;

-- Proposals of agents and skills that were deleted before their delete took them along.
DELETE FROM self_learning_proposals p
    WHERE (p.resource_type = 'agent' AND NOT EXISTS (SELECT 1 FROM agents a WHERE a.id = p.resource_id))
       OR (p.resource_type = 'skill' AND NOT EXISTS (SELECT 1 FROM skills s WHERE s.id = p.resource_id));
