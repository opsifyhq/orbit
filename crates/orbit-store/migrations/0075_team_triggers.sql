-- #577: an agent team can be scheduled like an agent. A trigger targets exactly one
-- agent or one agent team; team triggers use the same scheduler and firing history.
ALTER TABLE triggers
    ALTER COLUMN agent_id DROP NOT NULL,
    ADD COLUMN IF NOT EXISTS agent_team_id uuid REFERENCES agent_teams(id) ON DELETE CASCADE;

ALTER TABLE triggers
    ADD CONSTRAINT triggers_exactly_one_target
    CHECK ((agent_id IS NOT NULL) <> (agent_team_id IS NOT NULL));

CREATE INDEX IF NOT EXISTS triggers_agent_team_idx
    ON triggers (agent_team_id, created_at DESC);
