-- Memory v2: curated knowledge kinds alongside episodic short_term/summary entries.
ALTER TABLE agent_memory DROP CONSTRAINT IF EXISTS agent_memory_kind_check;
ALTER TABLE agent_memory
    ADD CONSTRAINT agent_memory_kind_check
    CHECK (kind IN ('short_term', 'summary', 'fact', 'preference', 'state'));
