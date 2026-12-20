-- The audit log page counts the entries its filter matches on every page, and lists
-- them newest first. Filtered by action, both read every entry of the organization
-- without this index. (A filter by area, the family before the first dot, is not
-- served by it.)
CREATE INDEX IF NOT EXISTS audit_logs_org_action_idx
    ON audit_logs (org_id, action, id DESC);

-- Retention prunes settled schedule occurrences that finished before a cutoff, in
-- batches of 5000. Without this index each batch scanned the table for them.
CREATE INDEX IF NOT EXISTS schedule_occurrences_settled_idx
    ON schedule_occurrences (finished_at)
    WHERE outcome IS NOT NULL;
