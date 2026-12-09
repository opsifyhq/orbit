-- #424: publish an agent or agent team as an A2A server. Publication is resource-level,
-- not part of the immutable agent version.
ALTER TABLE agents
    ADD COLUMN IF NOT EXISTS a2a_enabled boolean NOT NULL DEFAULT false;

ALTER TABLE agent_teams
    ADD COLUMN IF NOT EXISTS a2a_enabled boolean NOT NULL DEFAULT false;
