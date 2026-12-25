-- New registrations only. No observation on an old source opts anyone in.
CREATE TABLE deployment_duties (
    source_id uuid PRIMARY KEY,
    org_id uuid NOT NULL,
    responsibility_id uuid NOT NULL UNIQUE,
    version integer NOT NULL,
    profile_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    target jsonb NOT NULL,
    last_fault text,
    fault_at timestamptz,
    FOREIGN KEY(org_id,source_id) REFERENCES intake_sources(org_id,id) ON DELETE CASCADE,
    FOREIGN KEY(responsibility_id,version) REFERENCES responsibility_versions(responsibility_id,version) ON DELETE CASCADE
);

-- The incident itself is the idempotency key. A suppressed opening is history too.
CREATE TABLE deployment_investigations (
    incident_id uuid PRIMARY KEY REFERENCES incidents(id) ON DELETE CASCADE,
    source_id uuid NOT NULL REFERENCES deployment_duties(source_id) ON DELETE CASCADE,
    owner_id uuid NOT NULL,
    admitted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    reason text NOT NULL,
    deadline timestamptz NOT NULL,
    attempts integer NOT NULL DEFAULT 0 CHECK(attempts BETWEEN 0 AND 3)
);
CREATE INDEX deployment_history ON deployment_investigations(source_id,admitted_at DESC);
CREATE UNIQUE INDEX deployment_target ON deployment_duties(org_id,connection_id,(target->>'uid'));

CREATE VIEW active_deployment_duties AS
SELECT d.*,r.owner_user_id,(v.spec->'budgets'->>'occurrencesPerDay')::int AS daily_limit
FROM deployment_duties d
JOIN responsibilities r ON r.id=d.responsibility_id AND r.org_id=d.org_id
JOIN responsibility_versions v ON v.responsibility_id=r.id AND v.version=d.version
JOIN users u ON u.id=r.owner_user_id AND u.org_id=d.org_id
JOIN intake_sources s ON s.id=d.source_id AND s.worker_profile_id=d.profile_id
JOIN connections c ON c.id=d.connection_id AND c.org_id=d.org_id
JOIN connectors k ON k.id=c.connector_id
WHERE s.paused_at IS NULL AND s.version=1 AND r.state='active' AND r.current_version=d.version
  AND u.status='active' AND c.status='active' AND k.slug='kubernetes'
  AND c.config->>'apiServer'=d.target->>'server'
  AND c.config->'namespaces' @> jsonb_build_array(d.target->>'namespace')
  AND c.config->'allowedResources' @> '["deployments"]'::jsonb;
