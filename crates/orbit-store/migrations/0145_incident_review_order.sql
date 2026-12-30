-- Seek from the review cursor and stop after 100 current transitions.
-- The primary key (incident_id, version) checks for newer versions.
CREATE INDEX incident_review_order ON incident_transitions(recorded_at DESC, incident_id DESC);
