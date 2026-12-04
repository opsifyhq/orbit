- Worker tokens issued through the API now expire after 90 days by default, configurable
  with `ORBIT_WORKER_TOKEN_TTL_DAYS` (1–3650). Existing non-revoked tokens without an
  expiry get one 90-day expiry at migration time.
