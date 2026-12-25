- Removing the group mappings, or the option to update roles at every sign-in, under
  [Settings](docs/development/oidc.md#configure-from-the-ui) now also works when
  `ORBIT_OIDC_GROUP_ROLES`, `ORBIT_OIDC_TEAM_GROUPS` or `ORBIT_OIDC_SYNC_ROLES` is set.
  **Upgrade:** a mapping that you removed before this release is shown again, as it is still in
  effect: check **Access → Policy** and remove it once more. Nothing that was in
  effect is taken away by the upgrade.
- An API that cannot read the saved sign-in settings when it starts now stops with an error, so
  that it is started again. **Upgrade:** saved settings that are not valid are now reported as
  an error in the log.
- The sign-in form saves only the fields that you changed. **Upgrade:** reload pages that were
  open during the upgrade.
