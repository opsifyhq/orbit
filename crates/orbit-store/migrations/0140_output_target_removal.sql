-- Deleting an agent removes the outputs that had it as their only target, and no other: an
-- organization-wide output has no targets either, and the rule of migration 0062 deleted it
-- with the first agent that was deleted.
CREATE OR REPLACE FUNCTION orbit_remove_agent_from_outputs() RETURNS trigger AS $$
BEGIN
    DELETE FROM outputs
    WHERE org_id = OLD.org_id
      AND team_id IS NULL
      AND OLD.id = ANY(agent_ids)
      AND agent_ids <@ ARRAY[OLD.id];

    UPDATE outputs
    SET agent_ids = array_remove(agent_ids, OLD.id), updated_at = now()
    WHERE OLD.id = ANY(agent_ids);
    RETURN OLD;
END;
$$ LANGUAGE plpgsql;
