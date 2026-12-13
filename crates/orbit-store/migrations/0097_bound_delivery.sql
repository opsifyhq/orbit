-- Version 2 write receipts and delivery verification (ADR 0020, #698).
--
-- A write to a repository named by instance and stable id is recorded here, never in
-- github_write_receipts: an older API replica decodes that table's intents strictly
-- and would fail on a version 2 body. Version 1 rows are not rewritten or copied.

-- One row per broker write. The intent is stored before network I/O, the
-- confirmation once the code host's state was read back by repository id. A row
-- without a confirmation is a write whose outcome is unknown. No credentials,
-- patches or agent text.
CREATE TABLE bound_write_receipts (
    execution_id uuid NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
    write_id uuid NOT NULL,
    intent jsonb NOT NULL,
    confirmation jsonb,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    confirmed_at timestamptz,
    PRIMARY KEY (execution_id, write_id),
    CHECK ((confirmation IS NULL) = (confirmed_at IS NULL))
);

-- A consumed approval authorizes exactly one write.
CREATE UNIQUE INDEX bound_write_receipts_approval
    ON bound_write_receipts ((intent->>'approvalId'))
    WHERE intent ? 'approvalId';

-- Latest comparison of a team run's version 2 receipts with the code host. Same
-- shape as github_delivery_verifications, plus the attempt it was made for.
CREATE TABLE bound_delivery_verifications (
    team_run_id uuid PRIMARY KEY REFERENCES team_runs(id) ON DELETE CASCADE,
    org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    attempt_digest text NOT NULL CHECK (attempt_digest ~ '^[0-9a-f]{64}$'),
    status text NOT NULL CHECK (status IN
        ('verified','missing','ambiguous','mismatched','stale','unreadable','unsupported')),
    reason text NOT NULL,
    observed jsonb NOT NULL DEFAULT '{}'::jsonb,
    -- Consecutive unreadable results. Bounds the automatic read retries.
    unreadable_attempts integer NOT NULL DEFAULT 0,
    checked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    next_check_at timestamptz
);

CREATE INDEX bound_delivery_verifications_due
    ON bound_delivery_verifications (next_check_at)
    WHERE next_check_at IS NOT NULL;
