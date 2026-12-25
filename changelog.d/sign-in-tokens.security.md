- Sign-in with OIDC needs an audience (`aud`) in the token. **Upgrade:** signing in through
  the web app is not affected. A script or service that calls the API with an access token
  needs `aud` to hold `ORBIT_OIDC_AUDIENCE`; in Keycloak, add an audience mapper to the
  client.
- `email_verified` in a sign-in token counts only for the address in the `email` claim.
  **Upgrade:** with another `ORBIT_OIDC_EMAIL_CLAIM`, an invited person whose claim differs
  from their email address gets a 403 at the first sign-in. If people cannot change that claim
  themselves at your provider, set `ORBIT_OIDC_REQUIRE_VERIFIED_EMAIL=false`. People who signed
  in before are not affected. See [Linking by email](docs/development/oidc.md#linking-by-email).
