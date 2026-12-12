-- Where a team's work source scan resumes at the next poll (#660). A page number
-- of the provider's oldest-first listing; 1 after the scan reached the end.
-- 0088 and 0089 are taken by #655 and #657.
ALTER TABLE agent_teams
    ADD COLUMN IF NOT EXISTS work_source_page integer NOT NULL DEFAULT 1,
    -- Set when the provider throttled a poll: no request is sent before this time.
    ADD COLUMN IF NOT EXISTS work_source_not_before timestamptz;
