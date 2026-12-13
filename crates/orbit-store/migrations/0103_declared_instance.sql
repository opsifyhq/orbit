-- #700: one GitLab instance behind two addresses.
--
-- `owner_key` names the instance by the address of the connection, so the same issue
-- reached through two addresses of one instance has two owner keys. `declared_key`
-- names the instance by the address the instance itself reports (the origin of the
-- issue's `web_url`), which is the same through every address. One unfinished item
-- may hold a declared key, as one may hold an owner key.
--
-- Items stored before this migration have no declared key and are not covered until
-- they end.
ALTER TABLE team_queue_items
    ADD COLUMN IF NOT EXISTS declared_key text;

CREATE UNIQUE INDEX IF NOT EXISTS team_queue_items_declared_owner
    ON team_queue_items (declared_key)
    WHERE declared_key IS NOT NULL AND claim_state IS NOT NULL
      AND status IN ('pending', 'running', 'failed');
