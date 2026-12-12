-- GitHub write receipts and the delivery verification derived from them (#657).
-- 0088 is taken by the check receipts of #655.

-- One row per broker write. The intent is stored before network I/O, the
-- confirmation once GitHub answered. No credentials, patches or agent text.
CREATE TABLE github_write_receipts (
    execution_id uuid NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
    write_id uuid NOT NULL,
    intent jsonb NOT NULL,
    confirmation jsonb,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    confirmed_at timestamptz,
    PRIMARY KEY (execution_id, write_id)
);

-- A consumed approval authorizes exactly one write.
CREATE UNIQUE INDEX github_write_receipts_approval
    ON github_write_receipts ((intent->>'approvalId'))
    WHERE intent ? 'approvalId';

-- Latest comparison of a team run's receipts with the remote state. `observed`
-- holds the identities GitHub returned, for later reconciliation.
CREATE TABLE github_delivery_verifications (
    team_run_id uuid PRIMARY KEY REFERENCES team_runs(id) ON DELETE CASCADE,
    org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    status text NOT NULL CHECK (status IN
        ('verified','missing','ambiguous','mismatched','stale','unreadable','unsupported')),
    reason text NOT NULL,
    observed jsonb NOT NULL DEFAULT '{}'::jsonb,
    -- Consecutive unreadable results. Bounds the automatic read retries.
    unreadable_attempts integer NOT NULL DEFAULT 0,
    checked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    next_check_at timestamptz
);

CREATE INDEX github_delivery_verifications_due
    ON github_delivery_verifications (next_check_at)
    WHERE next_check_at IS NOT NULL;
