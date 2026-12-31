-- A source is immutable history, but only the current, non-retired version
-- reserves the target. Pausing or losing access must not give the target away.
ALTER TABLE deployment_duties ADD COLUMN released_at timestamptz;
ALTER TABLE deployment_duties DROP CONSTRAINT deployment_duties_responsibility_id_key;
ALTER TABLE deployment_duties ADD UNIQUE (responsibility_id,version);
DROP INDEX deployment_target;

CREATE FUNCTION release_deployment_reservation() RETURNS trigger AS $$
BEGIN
    UPDATE deployment_duties SET released_at = clock_timestamp()
    WHERE responsibility_id = NEW.id AND released_at IS NULL
      AND (version <> NEW.current_version OR NEW.state = 'retired');
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

-- Binding takes a share lock on this same responsibility. Cover older API
-- replicas during upgrades as well as future version and retirement paths.
CREATE TRIGGER deployment_reservation_release
    AFTER UPDATE OF current_version, state ON responsibilities
    FOR EACH ROW WHEN (NEW.current_version <> OLD.current_version OR NEW.state = 'retired')
    EXECUTE FUNCTION release_deployment_reservation();

UPDATE deployment_duties d SET released_at = clock_timestamp()
FROM responsibilities r WHERE r.id = d.responsibility_id
  AND (d.version <> r.current_version OR r.state = 'retired');

CREATE UNIQUE INDEX deployment_target
    ON deployment_duties(org_id,connection_id,(target->>'uid')) WHERE released_at IS NULL;

-- Apply the exact observer grant to pre-existing versions too. Keep inactive
-- registrations and their incident history readable to reviewers.
CREATE OR REPLACE VIEW active_deployment_duties AS
SELECT d.source_id,d.org_id,d.responsibility_id,d.version,d.profile_id,d.connection_id,
       d.target,d.last_fault,d.fault_at,r.owner_user_id,(v.spec->'budgets'->>'occurrencesPerDay')::int AS daily_limit
FROM deployment_duties d
JOIN responsibilities r ON r.id=d.responsibility_id AND r.org_id=d.org_id
JOIN responsibility_versions v ON v.responsibility_id=r.id AND v.version=d.version
JOIN users u ON u.id=r.owner_user_id AND u.org_id=d.org_id
JOIN intake_sources s ON s.id=d.source_id AND s.worker_profile_id=d.profile_id
JOIN connections c ON c.id=d.connection_id AND c.org_id=d.org_id
JOIN connectors k ON k.id=c.connector_id
WHERE d.released_at IS NULL
  AND v.spec->'actions' @> '[{"capability":"kubernetes.deployments.get","effect":"read","approvalRequired":false}]'::jsonb
  AND s.paused_at IS NULL AND s.version=1 AND r.state='active' AND r.current_version=d.version
  AND u.status='active' AND c.status='active' AND k.slug='kubernetes'
  AND c.config->>'apiServer'=d.target->>'server'
  AND c.config->'namespaces' @> jsonb_build_array(d.target->>'namespace')
  AND c.config->'allowedResources' @> '["deployments"]'::jsonb;
