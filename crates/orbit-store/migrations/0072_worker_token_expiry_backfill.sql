-- #566: tokens created before TTLs were applied must not stay valid forever. Give the
-- remaining non-revoked tokens one default TTL from the upgrade; operators can rotate
-- them earlier from Workers or the API.
UPDATE worker_tokens
SET expires_at = now() + interval '90 days'
WHERE expires_at IS NULL AND revoked_at IS NULL;
