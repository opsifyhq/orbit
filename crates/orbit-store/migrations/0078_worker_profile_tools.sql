-- Catalog tools a worker profile adds to its workers (ADR 0018, step 2).
ALTER TABLE worker_profiles
    ADD COLUMN IF NOT EXISTS tools text[] NOT NULL DEFAULT '{}';
