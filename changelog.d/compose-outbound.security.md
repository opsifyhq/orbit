- The Compose stack now passes `ORBIT_OUTBOUND_MODE`, `ORBIT_OUTBOUND_ALLOW_PRIVATE` and
  `ORBIT_OUTBOUND_ALLOWED_HOSTS` from `.env` to the API, the launcher and the workers.
  **Upgrade:** if your `.env` sets one of them, it now takes effect: list the internal hosts
  that your connections, providers and agents need.
