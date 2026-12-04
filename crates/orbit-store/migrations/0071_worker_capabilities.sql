-- #566: a worker reports the version and connector kinds it can serve. Claiming uses
-- those capabilities so an older worker cannot take an execution whose connector tools
-- it does not implement. The execution keeps the version that claimed it for diagnosis.
ALTER TABLE worker_heartbeats
    ADD COLUMN IF NOT EXISTS version text,
    ADD COLUMN IF NOT EXISTS connectors text[] NOT NULL DEFAULT '{}';

ALTER TABLE executions
    ADD COLUMN IF NOT EXISTS worker_version text;
