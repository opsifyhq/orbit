-- Why the last connection test failed, so the Connectors list can say it without a new
-- test. Set only by a failed check and cleared by a passing one; never a credential.
ALTER TABLE connections ADD COLUMN IF NOT EXISTS last_check_message text;
