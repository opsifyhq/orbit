-- #701: issue synchronization for GitLab, and who wrote the completion comment.
--
-- `provider` and `instance` pin an operation to the code host it was planned for, so
-- a team that is later pointed at another host cannot send the write to a project of
-- the same name there. Existing rows are GitHub's; their instance is not known and is
-- recorded with their next write.
--
-- `repository_id` is the code host's stable id of the repository, when the run was
-- bound to one. A GitLab operation is addressed by it, never by a path that may name
-- another project by the time of a retry.
--
-- `writer_ids` are the code host's ids of the accounts a comment's write requests
-- went out as. A comment that carries the run's marker counts only when one of them
-- wrote it. `writer_unknown` records a request sent with a credential whose account
-- the code host did not reveal.
--
-- `hold` says why an operation waits for a person although no write is in doubt: the
-- issue shows this run's marker in a comment ORBIT cannot take for its own.
ALTER TABLE team_issue_sync
    ADD COLUMN provider text NOT NULL DEFAULT 'github' CHECK (provider IN ('github', 'gitlab')),
    ADD COLUMN instance text,
    ADD COLUMN repository_id bigint,
    ADD COLUMN writer_ids bigint[] NOT NULL DEFAULT '{}',
    ADD COLUMN writer_unknown boolean NOT NULL DEFAULT false,
    ADD COLUMN hold text CHECK (hold IN ('duplicate_comment', 'foreign_marker', 'unknown_writer'));
