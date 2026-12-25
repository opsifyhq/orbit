- Sign-in settings saved without an issuer are shown as they are in effect (#1022). With
  OIDC configured in the environment and a saved row without an issuer, as older releases
  could store one, **Settings → Sign-in**, **Access → Policy** and
  `GET /api/v1/settings/oidc` showed the saved values, for example "require a mapped group"
  as on, while sign-in used the environment's. They now show what sign-in uses, and a save
  from there stores the issuer with it and applies at the next start. A saved
  `requireMappedGroup: true` counts without an issuer when a group or team mapping saved
  with it is in effect. **Upgrade:** if you configure OIDC in the environment, open
  **Access → Policy** after the upgrade and check "require a mapped group", the mappings and
  the default role: values that were shown before and are gone now were never in effect.
  The API logs a warning at its start when a saved requirement is not in effect. See
  [the OIDC guide](docs/development/oidc.md#configure-from-the-ui).
