-- #740 (ADR 0029): the version of the responsibility an artifact's work ran under.
--
-- Written with the artifact, beside its work. Absent for an artifact of no work, for
-- work nobody's responsibility started (a request, a queue item), and for one stored
-- before this migration or by an older API replica: an artifact is never changed, so
-- none is filled in afterwards. Those that name their work still lead to it there.
ALTER TABLE artifacts
    ADD COLUMN responsibility_id      uuid,
    ADD COLUMN responsibility_version integer CHECK (responsibility_version >= 1),
    ADD CONSTRAINT artifacts_responsibility_is_one_version
        CHECK ((responsibility_id IS NULL) = (responsibility_version IS NULL)),
    ADD CONSTRAINT artifacts_responsibility_is_of_work
        CHECK (responsibility_id IS NULL OR work_id IS NOT NULL);
