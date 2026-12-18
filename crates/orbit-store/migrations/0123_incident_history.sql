-- Each source belongs to one organization. Use a composite foreign key to
-- prevent a source from being associated with a different tenant.
CREATE UNIQUE INDEX intake_source_tenant_id ON intake_sources(org_id,id);

CREATE TABLE incidents (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id uuid NOT NULL,
    source_id uuid NOT NULL,
    key text NOT NULL,
    occurrence bigint NOT NULL,
    UNIQUE (source_id,key,occurrence),
    FOREIGN KEY (org_id,source_id) REFERENCES intake_sources(org_id,id) ON DELETE CASCADE,
    FOREIGN KEY (source_id,key,occurrence) REFERENCES intake_openings(source_id,key,occurrence) ON DELETE CASCADE
);

CREATE TABLE incident_transitions (
    incident_id uuid NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
    version bigint NOT NULL CHECK (version > 0),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    observed_sequence bigint NOT NULL CHECK (observed_sequence >= 0),
    owner_id uuid,
    phase text NOT NULL CHECK (phase IN ('open','acknowledged','investigating','mitigating','observing','resolved','reopened')),
    severity text NOT NULL CHECK (severity IN ('warning','critical')),
    PRIMARY KEY (incident_id,version),
    CHECK ((version = 1) = (phase IN ('open','reopened'))),
    CHECK (version = 1 OR owner_id IS NOT NULL)
);

-- Existing open observations retain their original admission time. No
-- retrospective claim about a specific sequence is possible.
WITH initial AS (
    INSERT INTO incidents(org_id,source_id,key,occurrence)
    SELECT s.org_id,o.source_id,o.key,o.occurrence
    FROM intake_openings o JOIN intake_sources s ON s.id=o.source_id
    WHERE s.kind='kubernetes.watch' AND o.closed_at IS NULL
    RETURNING *
)
INSERT INTO incident_transitions(incident_id,version,recorded_at,observed_sequence,phase,severity)
SELECT i.id,1,o.opened_at,0,CASE WHEN i.occurrence=1 THEN 'open' ELSE 'reopened' END,'warning'
FROM initial i JOIN intake_openings o USING (source_id,key,occurrence);
