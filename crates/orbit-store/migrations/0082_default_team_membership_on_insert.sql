-- Every user belongs to their organization's Default access team (#E2E quality pass).
--
-- Migration 0032 backfilled the membership once, but users created afterwards (an OIDC
-- first login, the dev bootstrap owner) never joined. With team isolation on, which is the
-- default, a new operator or viewer then saw none of the Default-owned resources, and a
-- Community install cannot add members by hand (the teams feature is licensed).
--
-- Owners and admins lead the team, like migration 0027; everyone else is a member. The
-- triggers fire on insert only, so a membership removed later on purpose stays removed.

CREATE OR REPLACE FUNCTION join_default_access_team() RETURNS trigger AS $$
BEGIN
    INSERT INTO team_members (team_id, user_id, role)
    SELECT t.id, NEW.id, CASE WHEN NEW.role IN ('owner', 'admin') THEN 'lead' ELSE 'member' END
    FROM access_teams t
    WHERE t.org_id = NEW.org_id AND t.slug = 'default'
    ON CONFLICT (team_id, user_id) DO NOTHING;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS users_join_default_access_team ON users;
CREATE TRIGGER users_join_default_access_team
    AFTER INSERT ON users
    FOR EACH ROW EXECUTE FUNCTION join_default_access_team();

-- A Default team created after its organization's first users (bootstrap order) takes them in.
CREATE OR REPLACE FUNCTION default_access_team_takes_org_users() RETURNS trigger AS $$
BEGIN
    IF NEW.slug = 'default' THEN
        INSERT INTO team_members (team_id, user_id, role)
        SELECT NEW.id, u.id, CASE WHEN u.role IN ('owner', 'admin') THEN 'lead' ELSE 'member' END
        FROM users u
        WHERE u.org_id = NEW.org_id
        ON CONFLICT (team_id, user_id) DO NOTHING;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS access_teams_default_takes_org_users ON access_teams;
CREATE TRIGGER access_teams_default_takes_org_users
    AFTER INSERT ON access_teams
    FOR EACH ROW EXECUTE FUNCTION default_access_team_takes_org_users();

-- Users created since 0032 join now. Only users in no access team at all: someone an
-- admin took out of Default on purpose (and placed elsewhere) stays out.
INSERT INTO team_members (team_id, user_id, role)
SELECT t.id, u.id, CASE WHEN u.role IN ('owner', 'admin') THEN 'lead' ELSE 'member' END
FROM access_teams t
JOIN users u ON u.org_id = t.org_id
WHERE t.slug = 'default'
  AND NOT EXISTS (SELECT 1 FROM team_members m WHERE m.user_id = u.id)
ON CONFLICT (team_id, user_id) DO NOTHING;
