- The fixed worker Deployment no longer sets `ORBIT_OIDC_ISSUER` and `ORBIT_OIDC_AUDIENCE`,
  and the host worker scripts no longer export `ORBIT_DATABASE_URL`, `ORBIT_NATS_URL` or
  the development `ORBIT_MASTER_KEY`. The worker never read them; it talks only to the API.
