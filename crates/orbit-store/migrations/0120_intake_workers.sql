-- Who may read a source (#743): the workers of one profile. A source without a profile
-- is read by nobody, so a deleted profile closes its sources and does not open them.
ALTER TABLE intake_sources
    ADD COLUMN worker_profile_id uuid REFERENCES worker_profiles(id) ON DELETE SET NULL,
    -- The worker token the lease was granted to. The generation is a small number and
    -- proves nothing about who names it.
    ADD COLUMN lease_token_id uuid;
CREATE INDEX intake_sources_profile_idx ON intake_sources (worker_profile_id)
    WHERE worker_profile_id IS NOT NULL;
