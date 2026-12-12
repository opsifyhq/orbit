-- One immutable result per check, phase and dispatch. No command output.
CREATE TABLE execution_checks (
    execution_id uuid NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
    dispatched_at timestamptz NOT NULL,
    repository text NOT NULL,
    report jsonb NOT NULL,
    captured_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    check_id text GENERATED ALWAYS AS (report->>'check') STORED,
    phase text GENERATED ALWAYS AS (report->>'phase') STORED,
    PRIMARY KEY (execution_id, dispatched_at, check_id, phase)
);
