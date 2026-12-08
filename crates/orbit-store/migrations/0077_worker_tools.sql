-- ADR 0018, step 1: the command-line tools a worker found on its PATH at startup,
-- as reported on every heartbeat: a JSON list of { "slug", "version"? }. Informational
-- only; claims do not filter on it yet. Older workers report nothing.
ALTER TABLE worker_heartbeats
    ADD COLUMN IF NOT EXISTS tools jsonb NOT NULL DEFAULT '[]'::jsonb;
