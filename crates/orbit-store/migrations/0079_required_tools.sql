-- Tool requirements (ADR 0018, step 3). A skill declares the command-line tools it needs;
-- the requirement is versioned with the skill. An execution keeps the union of its agent
-- version's and skills' requirements, taken when it is created, and only a worker that
-- reported every one of those tools claims it.
ALTER TABLE skills
    ADD COLUMN IF NOT EXISTS required_tools text[] NOT NULL DEFAULT '{}';
ALTER TABLE skill_versions
    ADD COLUMN IF NOT EXISTS required_tools text[] NOT NULL DEFAULT '{}';
ALTER TABLE executions
    ADD COLUMN IF NOT EXISTS required_tools text[] NOT NULL DEFAULT '{}';
