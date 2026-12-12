-- Keep the target and scheduled instant even if a trigger is later removed.
-- No task text or credentials in the occurrence ledger.
CREATE TABLE schedule_occurrences (
    org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    trigger_id uuid NOT NULL,
    scheduled_at timestamptz NOT NULL,
    agent_id uuid,
    team_id uuid,
    outcome text CHECK (outcome IN ('started','skipped','failed')),
    reason text,
    run_id uuid,
    finished_at timestamptz,
    PRIMARY KEY (trigger_id, scheduled_at),
    CHECK (num_nonnulls(agent_id, team_id) = 1),
    CHECK ((outcome IS NULL) = (finished_at IS NULL)),
    CHECK ((outcome IS NOT DISTINCT FROM 'started') = (run_id IS NOT NULL))
);
CREATE INDEX schedule_pending ON schedule_occurrences(scheduled_at,trigger_id) WHERE outcome IS NULL;
