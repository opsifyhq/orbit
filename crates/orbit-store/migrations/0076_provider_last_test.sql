-- The result of the last connection test of a provider, so the UI can show whether it was
-- reachable and when, instead of treating "enabled" as healthy. Cleared when the base URL
-- or the credential changes, because the result no longer describes what is stored.
ALTER TABLE providers
    ADD COLUMN IF NOT EXISTS last_test_at timestamptz,
    ADD COLUMN IF NOT EXISTS last_test_ok boolean,
    ADD COLUMN IF NOT EXISTS last_test_latency_ms bigint,
    ADD COLUMN IF NOT EXISTS last_test_model_count integer,
    ADD COLUMN IF NOT EXISTS last_test_error text;
