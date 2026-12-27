- The launcher admission policy refuses a worker pod that mounts a registry Secret
  (`imagePullSecrets`, `launcher.imagePullSecret`) as a volume, also when a broad
  `launcher.authSecrets` pattern matches its name. **Upgrade:** a platform team that
  installs these policies itself applies them again.
